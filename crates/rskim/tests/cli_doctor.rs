//! E2E integration tests for `skim doctor` — hook integrity reporting (#471).
//!
//! Each test uses `skim_sandboxed` with a `TempDir`-scoped home directory so
//! that `skim init` and `skim doctor` cannot touch the developer's real
//! `~/.gemini/GEMINI.md`, `~/.skim/bin/`, or any other real home-dir state
//! (PF-017 avoids PF-017).
//!
//! The default cwd for every invocation is the sandbox home directory (which is
//! NOT a git repository), pinned by `common::skim_sandboxed` itself; the one test
//! that needs a repository chains its own `current_dir`. For `skim doctor` the
//! default makes the staleness-vs-HEAD check skip deterministically and cannot
//! cause spurious exit-1s. For `skim init` it matters more: an install walks
//! ancestors of the cwd for a project root and rewrites `post-commit`,
//! `post-merge` and `post-checkout` in that repository — at the cargo-supplied
//! cwd, the skim clone this test binary was built from.
//!
//! ## PATH isolation
//!
//! `skim doctor`'s $PATH scan reports drift when the binary that WINS on PATH
//! differs from the binary being tested (e.g. `target/release/skim` on PATH
//! vs `target/debug/skim` running the test). To prevent this spurious exit-1,
//! tests that assert exit-0 MUST pass a controlled PATH that puts the test
//! binary's directory first via `common::hermetic_path()`.
//!
//! Tests asserting exit-1 (`test_doctor_exits_1_and_names_tamper_...`) also
//! use `common::hermetic_path()` for consistency and to ensure the asserted drift comes
//! only from the tampered hook, not PATH state.

use std::io::Write;
use tempfile::TempDir;
mod common;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

// ============================================================================
// Helpers
// ============================================================================

/// Install the skim hook into a sandboxed home directory.
///
/// Uses `--agent claude-code --no-guidance --no-wrappers` to avoid interactive
/// prompts and to confine mutations to the known `.claude/hooks/` path.
///
/// The cwd pin is deliberate redundancy: `common::skim_sandboxed` already sets
/// it, and it is restated at this file's only install site because the old-hook
/// cleanup of `skim init` rewrites the hooks of a repository that encloses the
/// cwd, in the developer's working copy, outside every directory the sandbox owns.
fn do_sandboxed_init(home: &std::path::Path) {
    common::skim_sandboxed(home)
        .args([
            "init",
            "--agent",
            "claude-code",
            "--no-guidance",
            "--no-wrappers",
        ])
        .current_dir(home)
        .env("PATH", common::hermetic_path())
        .assert()
        .success();
}

/// Path to the installed hook script inside the sandbox.
fn hook_script_path(home: &std::path::Path) -> std::path::PathBuf {
    home.join(".claude/hooks/skim-rewrite.sh")
}

/// Path to the SHA-256 manifest inside the sandbox.
fn manifest_path(home: &std::path::Path) -> std::path::PathBuf {
    home.join(".claude/hooks/skim-claude-code.sha256")
}

// ============================================================================
// Dev-pinned hook helpers (commit-gate waiver)
// ============================================================================

/// The dev declaration an installed hook script carries.
///
/// Duplicated from `cmd::hooks::HOOK_DEV_MARKER`, which is `pub(crate)` inside a
/// bin-only crate and therefore unreachable from an integration test. The
/// duplication is deliberate and load-bearing: this literal is the on-disk
/// contract, so a test that imported the constant would follow the production
/// spelling wherever it moved and could never fail on a format change.
const DEV_MARKER_LINE: &str = "export SKIM_HOOK_DEV=1";

/// A short SHA that is not any real build of skim.
const STALE_COMMIT: &str = "0ddba11";

/// Rewrite the installed hook script's commit pin to [`STALE_COMMIT`], optionally
/// appending the dev declaration.
///
/// Returns `false` when the binary was built without an embedded commit
/// (`SKIM_HOOK_COMMIT=unknown`): `hook_is_current()` skips the commit check
/// entirely for those builds, so there is no gate for a waiver to act on and the
/// caller must skip rather than assert a vacuous pass. Callers announce that skip
/// on stderr, and
/// [`hook_script_records_a_resolvable_commit_so_the_dev_tests_are_not_skipped`]
/// fails unconditionally when this branch becomes reachable, so the skip cannot
/// quietly retire the suite.
fn age_hook_script(home: &std::path::Path, declare_dev: bool) -> bool {
    let script = hook_script_path(home);
    let original = std::fs::read_to_string(&script).expect("hook script must exist after init");

    if original.contains("export SKIM_HOOK_COMMIT=unknown") {
        return false;
    }

    let mut aged = String::new();
    for line in original.lines() {
        if line.starts_with("export SKIM_HOOK_COMMIT=") {
            aged.push_str(&format!("export SKIM_HOOK_COMMIT={STALE_COMMIT}\n"));
        } else {
            aged.push_str(line);
            aged.push('\n');
        }
    }
    if declare_dev {
        aged.push_str(DEV_MARKER_LINE);
        aged.push('\n');
    }
    std::fs::write(&script, aged).expect("rewriting the hook script must succeed");
    true
}

/// Hex SHA-256 of a file, via whichever system hasher is available.
///
/// Returns `None` when neither `sha256sum` (coreutils) nor `shasum` (macOS) is
/// on PATH. `rskim` is a bin-only crate, so its `sha2` dependency is not linked
/// into integration tests and the digest cannot be computed in-process.
fn system_sha256(path: &std::path::Path) -> Option<String> {
    let candidates: [(&str, &[&str]); 2] = [("sha256sum", &[]), ("shasum", &["-a", "256"])];
    for (program, args) in candidates {
        let out = std::process::Command::new(program)
            .args(args)
            .arg(path)
            .output();
        if let Ok(o) = out
            && o.status.success()
        {
            let text = String::from_utf8_lossy(&o.stdout);
            if let Some(hex) = text.split_whitespace().next()
                && hex.len() == 64
                && hex.bytes().all(|b| b.is_ascii_hexdigit())
            {
                return Some(hex.to_string());
            }
        }
    }
    None
}

/// Re-stamp the manifest over the script's CURRENT bytes so integrity classifies
/// as `Verified` again after [`age_hook_script`] edited it.
///
/// Returns `false` when no system hasher is available (see [`system_sha256`]).
fn restamp_manifest(home: &std::path::Path) -> bool {
    let script = hook_script_path(home);
    let Some(hex) = system_sha256(&script) else {
        return false;
    };
    // Format is fixed by `cmd::integrity::write_hash_manifest`:
    // `sha256:<hex>  <script_name>\n`.
    std::fs::write(
        manifest_path(home),
        format!("sha256:{hex}  skim-rewrite.sh\n"),
    )
    .expect("writing the manifest must succeed");
    true
}

// ============================================================================
// E2E tests
// ============================================================================

/// After a fresh `skim init`, `skim doctor` must exit 0 (HEALTHY).
///
/// This is the failing test before #471: appending even one byte to the hook
/// script previously left doctor reporting ✓ healthy on exit 0 because
/// `print_hook_section` derived its verdict from `SKIM_HOOK_*` markers parsed
/// out of the script text rather than from the SHA-256 manifest.
#[test]
fn test_doctor_exits_0_after_clean_init() {
    let home = TempDir::new().unwrap();
    let home = home.path();

    // detect_installed_agents() in override-mode checks if the config dir
    // is an existing directory — create it before running init.
    std::fs::create_dir_all(home.join(".claude")).unwrap();

    do_sandboxed_init(home);

    // current_dir(home): the sandbox dir is not a git repo, so the
    // staleness-vs-HEAD check inside doctor skips and cannot cause exit 1.
    // common::hermetic_path(): ensures the test binary wins on $PATH so that the PATH
    // scan section does not report drift from an unrelated release build.
    common::skim_sandboxed(home)
        .arg("doctor")
        .current_dir(home)
        .env("PATH", common::hermetic_path())
        .assert()
        .success();
}

/// An install without its PostToolUse entry is not drift: doctor still exits 0
/// and prints one note that names the entry and the command that adds it.
#[test]
fn test_doctor_notes_a_missing_post_tool_use_entry_without_exit_1() {
    let home = TempDir::new().unwrap();
    let home = home.path();
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    do_sandboxed_init(home);
    let doctor = || {
        let mut cmd = common::skim_sandboxed(home);
        cmd.arg("doctor").current_dir(home);
        let assert = cmd.env("PATH", common::hermetic_path()).assert().success();
        String::from_utf8_lossy(&assert.get_output().stdout).into_owned()
    };
    assert!(
        !doctor().contains("PostToolUse"),
        "a full install has no note"
    );

    let path = home.join(".claude/settings.json");
    let mut json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    json["hooks"].as_object_mut().unwrap().remove("PostToolUse");
    std::fs::write(&path, json.to_string()).unwrap();

    let out = doctor();
    let note = "note: no PostToolUse entry; run `skim init --agent claude-code` to add it";
    assert!(out.contains(note), "stdout:\n{out}");
}

/// The note doctor prints for a PostToolUse hook that is not skim's.
const FOREIGN_POST_NOTE: &str = "other PostToolUse hook can select Bash: ";

/// A `PostToolUse` entry that selects Bash and runs `command`.
fn foreign_post_entry(command: &str) -> serde_json::Value {
    serde_json::json!({"matcher": "Bash", "hooks": [{"type": "command", "command": command}]})
}

/// Add `entry` under `hooks.PostToolUse` of the settings file at `path`.
///
/// Keeps whatever the file holds, so skim's own entries stay in place; a file
/// that does not exist yet starts empty.
fn add_post_tool_use_entry(path: &std::path::Path, entry: serde_json::Value) {
    let mut json: serde_json::Value = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    let entries = &mut json["hooks"]["PostToolUse"];
    match entries.as_array_mut() {
        Some(list) => list.push(entry),
        None => *entries = serde_json::json!([entry]),
    }
    std::fs::write(path, json.to_string()).unwrap();
}

/// Run `skim doctor` from `cwd`, require exit 0, and return stdout.
fn doctor_stdout_exit_0(home: &std::path::Path, cwd: &std::path::Path) -> String {
    let mut cmd = common::skim_sandboxed(home);
    cmd.arg("doctor").current_dir(cwd);
    let assert = cmd.env("PATH", common::hermetic_path()).assert().success();
    String::from_utf8_lossy(&assert.get_output().stdout).into_owned()
}

/// The doctor note lines for foreign PostToolUse hooks.
fn foreign_post_lines(stdout: &str) -> Vec<&str> {
    stdout
        .lines()
        .filter(|l| l.contains(FOREIGN_POST_NOTE))
        .collect()
}

/// Skim's own PostToolUse entry is never reported as another tool's hook.
#[test]
fn test_doctor_gives_no_foreign_post_hook_note_for_skims_own_entries() {
    let home = TempDir::new().unwrap();
    let home = home.path();
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    do_sandboxed_init(home);

    let out = doctor_stdout_exit_0(home, home);
    assert!(foreign_post_lines(&out).is_empty(), "stdout:\n{out}");
}

/// Claude Code also reads `settings.local.json`. A foreign PostToolUse hook there
/// gets one advisory note that names the file and the command; the exit code stays 0.
#[test]
fn test_doctor_notes_a_foreign_post_tool_use_hook_in_settings_local_json() {
    let home = TempDir::new().unwrap();
    let home = home.path();
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    do_sandboxed_init(home);
    let local = home.join(".claude/settings.local.json");
    add_post_tool_use_entry(&local, foreign_post_entry("/usr/bin/local-post-hook"));

    // cwd = home makes both scopes resolve to the same directory: the note must
    // still appear once, not once per scope.
    let out = doctor_stdout_exit_0(home, home);
    let lines = foreign_post_lines(&out);
    assert_eq!(lines.len(), 1, "stdout:\n{out}");
    assert!(
        lines[0].contains("/usr/bin/local-post-hook"),
        "{}",
        lines[0]
    );
    assert!(lines[0].contains("settings.local.json"), "{}", lines[0]);
}

/// A foreign PostToolUse hook in the project scope (`<cwd>/.claude`) is reported
/// when the global scope holds skim's install. The exit code stays 0.
#[test]
fn test_doctor_notes_a_foreign_post_tool_use_hook_in_the_other_scope() {
    let home = TempDir::new().unwrap();
    let home = home.path();
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    do_sandboxed_init(home);
    let project = home.join("proj");
    std::fs::create_dir_all(project.join(".claude")).unwrap();
    let settings = project.join(".claude/settings.json");
    add_post_tool_use_entry(&settings, foreign_post_entry("/usr/bin/project-post-hook"));

    let out = doctor_stdout_exit_0(home, &project);
    let lines = foreign_post_lines(&out);
    assert_eq!(lines.len(), 1, "stdout:\n{out}");
    assert!(
        lines[0].contains("/usr/bin/project-post-hook"),
        "{}",
        lines[0]
    );
    assert!(
        lines[0].contains("proj/.claude/settings.json"),
        "the note must name the project file: {}",
        lines[0]
    );
}

/// A foreign hook whose matcher cannot select Bash gives no note.
#[test]
fn test_doctor_gives_no_note_for_a_foreign_post_hook_that_cannot_select_bash() {
    let home = TempDir::new().unwrap();
    let home = home.path();
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    do_sandboxed_init(home);
    let entry = serde_json::json!({"matcher": "Edit|Write", "hooks": [
        {"type": "command", "command": "/usr/bin/edit-post-hook"}
    ]});
    add_post_tool_use_entry(&home.join(".claude/settings.local.json"), entry);

    let out = doctor_stdout_exit_0(home, home);
    assert!(foreign_post_lines(&out).is_empty(), "stdout:\n{out}");
}

/// Another hook's command text is filtered before doctor prints it.
#[test]
fn test_doctor_filters_a_foreign_hooks_command_text_before_printing_it() {
    let home = TempDir::new().unwrap();
    let home = home.path();
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    do_sandboxed_init(home);
    let nasty = foreign_post_entry("/usr/bin/x\u{1b}[31m\nEXTRA");
    add_post_tool_use_entry(&home.join(".claude/settings.local.json"), nasty);

    let out = doctor_stdout_exit_0(home, home);
    assert!(out.contains("/usr/bin/x"), "the hook is still named");
    assert!(!out.contains('\u{1b}'), "control byte reached stdout");
    assert!(
        !out.lines().any(|l| l.starts_with("EXTRA")),
        "a newline in a command started a new line:\n{out}"
    );
}

/// A settings file doctor cannot read is not a clean result: doctor says the file
/// was not checked, and the exit code stays 0.
#[test]
fn test_doctor_says_when_a_settings_file_could_not_be_checked_for_post_hooks() {
    let home = TempDir::new().unwrap();
    let home = home.path();
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    do_sandboxed_init(home);
    std::fs::write(home.join(".claude/settings.local.json"), "{ not json").unwrap();

    let out = doctor_stdout_exit_0(home, home);
    let line = out
        .lines()
        .find(|l| l.contains("could not read") && l.contains("settings.local.json"))
        .unwrap_or_else(|| panic!("no unreadable-file note in:\n{out}"));
    assert!(line.contains("PostToolUse"), "{line}");
}

/// After tampering with the hook script (appending one byte), `skim doctor`
/// must exit 1 AND name the tamper in stdout.
///
/// This is the core regression case for #471: the old code exited 0 even
/// after tampering because it read its verdict from the tampered bytes.
#[test]
fn test_doctor_exits_1_and_names_tamper_after_hook_modification() {
    let home = TempDir::new().unwrap();
    let home = home.path();

    std::fs::create_dir_all(home.join(".claude")).unwrap();
    do_sandboxed_init(home);

    // Verify the manifest exists (confirming init wrote it).
    assert!(
        manifest_path(home).exists(),
        "SHA-256 manifest must be written by skim init"
    );

    // Tamper: append exactly one byte to the hook script.
    let script = hook_script_path(home);
    let mut file = std::fs::OpenOptions::new()
        .append(true)
        .open(&script)
        .expect("hook script must exist after init");
    file.write_all(b"X").unwrap();
    drop(file);

    // Doctor must exit 1 AND say "tampered" in stdout.
    // common::hermetic_path() ensures drift comes only from the tamper, not PATH state.
    common::skim_sandboxed(home)
        .arg("doctor")
        .current_dir(home)
        .env("PATH", common::hermetic_path())
        .assert()
        .failure() // exit 1
        .stdout(predicates::prelude::predicate::str::contains("tampered"));
}

/// `skim doctor` must exit 1 and name "binary pin mismatch" when the hook was
/// installed by a binary at a different path but identical version and commit.
///
/// The trick: copy the test binary to a second path inside the TempDir, run
/// `init` from that copy (so the hook pins to the copy's path), then run
/// `doctor` from the original binary.  Same version and commit → integrity
/// stays `Verified` (no script bytes were changed); different canonical path →
/// `pin_is_current == false` → exit 1 with "binary pin mismatch".
///
/// This test verifies C-1: binary pin mismatch is advisory (⚠), NOT drift.
///
/// Two-clone scenario: init with a copied binary (so hook pins copy_path), then
/// run doctor with the original binary (same version + commit, different path).
/// After C-1, `pin_is_current == false` produces a `⚠` advisory line but does
/// NOT contribute to exit 1 — doctor exits 0.
///
/// The "binary pin mismatch" message must still appear so the user can see it,
/// just with `⚠` (advisory) instead of `✗` (drift) status.
///
/// Both invocations route through `skim_sandboxed_with_bin` (the single
/// authoritative sandbox env-var block) to satisfy PF-017.
#[cfg(unix)]
#[test]
fn test_doctor_exits_0_on_binary_pin_mismatch() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();

    std::fs::create_dir_all(home.join(".claude")).unwrap();

    // Copy the test binary to a second path inside the TempDir.
    let original_bin = common::skim_bin();
    let copy_path = home.join("skim-copy");
    std::fs::copy(&original_bin, &copy_path).expect("copying the test binary must succeed");

    // The copy is a regular file; mark it executable so init can invoke it.
    {
        let mut perms = std::fs::metadata(&copy_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&copy_path, perms).unwrap();
    }

    // Run `init` using the copy so the hook pins to copy_path (via
    // current_exe() inside the copy).  Routes through skim_sandboxed_with_bin
    // so the sandbox env-var block stays in one authoritative place (PF-017).
    //
    // Use the retry wrapper: on Linux, parallel tests can trigger ETXTBSY
    // (os error 26) when a concurrently-forked child inherits the writable fd
    // from std::fs::copy before it has exec'd and closed its O_CLOEXEC fds.
    common::skim_sandboxed_with_bin_retried(home, &copy_path, |cmd| {
        cmd.args([
            "init",
            "--agent",
            "claude-code",
            "--no-guidance",
            "--no-wrappers",
        ])
        .env("PATH", common::hermetic_path());
    })
    .success();

    // Run doctor from the original binary: same version/commit, different path
    // → Verified integrity, pin_is_current == false → exit 0 (advisory ⚠, not drift).
    common::skim_sandboxed(home)
        .arg("doctor")
        .current_dir(home)
        .env("PATH", common::hermetic_path())
        .assert()
        .success() // exit 0 — pin mismatch is advisory only (C-1 fix)
        .stdout(predicates::prelude::predicate::str::contains(
            "binary pin mismatch",
        ));
}

/// A second install path is healthy when the winner has the same file bytes.
#[cfg(unix)]
#[test]
fn test_doctor_path_copy_wins_with_advisory() {
    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let winner = dir.join("skim");
    std::fs::copy(common::skim_bin(), &winner).unwrap();

    let output = common::skim_sandboxed(&dir)
        .arg("doctor")
        .env(
            "PATH",
            format!("{}:{}", dir.display(), common::hermetic_path()),
        )
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let winner_prefix = format!("  → {}  v", winner.display());
    assert!(
        stdout.lines().any(|line| line.starts_with(&winner_prefix)
            && line.ends_with("[⚠ same bytes as the running binary]")),
        "expected a byte-identity advisory on the winning line:\n{stdout}"
    );
    assert_eq!(output.status.code(), Some(0));
}

/// Matching provenance text does not make a different executable healthy.
#[cfg(unix)]
#[test]
fn test_doctor_path_shim_with_same_version_and_commit_stays_drift() {
    use predicates::prelude::*;

    let tmp = TempDir::new().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let version_output = common::skim_sandboxed(&dir)
        .arg("--version")
        .output()
        .unwrap();
    assert!(version_output.status.success());
    let version_line = String::from_utf8(version_output.stdout).unwrap();
    let (version, commit) = version_line
        .trim()
        .strip_prefix("skim ")
        .unwrap()
        .split_once(" (")
        .unwrap();
    let commit = commit.strip_suffix(')').unwrap();
    assert_ne!(commit, "unknown");
    common::make_stub(&dir, "skim", &version_line, "", 0);

    common::skim_sandboxed(&dir)
        .arg("doctor")
        .env(
            "PATH",
            format!("{}:{}", dir.display(), common::hermetic_path()),
        )
        .assert()
        .code(1)
        .stdout(predicate::str::contains(format!(
            "  → {}  v{version}  commit {commit}  [WINS — not the running binary]\n",
            dir.join("skim").display(),
        )));
}

/// When the SHA-256 manifest is deleted (simulating a pre-manifest install),
/// `skim doctor` must exit 0 — `NoManifest` is advisory, not drift.
///
/// Users who installed skim before manifest support existed have done nothing
/// wrong and must not have their `skim doctor` exit-0 broken.
#[test]
fn test_doctor_exits_0_when_no_manifest() {
    let home = TempDir::new().unwrap();
    let home = home.path();

    std::fs::create_dir_all(home.join(".claude")).unwrap();
    do_sandboxed_init(home);

    // Delete the sidecar to simulate a pre-manifest install.
    let manifest = manifest_path(home);
    assert!(manifest.exists(), "manifest must exist before deletion");
    std::fs::remove_file(&manifest).unwrap();

    // NoManifest → advisory, not drift → exit 0.
    // common::hermetic_path() prevents PATH drift from an unrelated release build.
    common::skim_sandboxed(home)
        .arg("doctor")
        .current_dir(home)
        .env("PATH", common::hermetic_path())
        .assert()
        .success();
}

/// `skim doctor` must exit 0 when the compiled SHA is not found in the current
/// git repo — the end-user scenario (running doctor inside their own project,
/// which is not the skim source repo).
///
/// This is the C-2 regression test: before the fix, `print_staleness_section`
/// returned `true` (drift) when `git cat-file -e <sha>^{commit}` failed in the
/// cwd repo, causing exit 1 for every end user not running doctor from the skim
/// source directory.  After C-2, the "SHA not in this repo" case returns `false`
/// (neutral `–` line, no drift).
///
/// If `compiled_commit == "unknown"` (tarball build) or git is unavailable, the
/// staleness check is already skipped and the test trivially passes — that is
/// correct behaviour for those environments.
#[test]
fn test_doctor_does_not_exit_1_for_absent_sha() {
    let home = TempDir::new().unwrap();
    let home_path = home.path();

    std::fs::create_dir_all(home_path.join(".claude")).unwrap();
    do_sandboxed_init(home_path);

    // Create a throwaway git repo that does NOT contain the skim binary's SHA.
    let git_dir = TempDir::new().unwrap();
    let git_path = git_dir.path();

    let git_init_ok = std::process::Command::new("git")
        .arg("init")
        .current_dir(git_path)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false);

    if !git_init_ok {
        // git not available in this environment — the staleness check is
        // skipped inside doctor (no drift possible), so exit 0 is guaranteed.
        return;
    }

    // Create one dummy commit so the repo has a HEAD (needed for `in_repo` check).
    let _ = std::process::Command::new("git")
        .args([
            "-c",
            "user.email=test@example.com",
            "-c",
            "user.name=Test",
            "commit",
            "--allow-empty",
            "-m",
            "throwaway",
        ])
        .current_dir(git_path)
        .output();

    // Run doctor from inside the throwaway repo (which lacks the skim SHA).
    // After C-2: exits 0 (neutral `–` line for absent SHA, not drift).
    // Before C-2: would exit 1 ("SHA not found" → return true → exit 1).
    common::skim_sandboxed(home_path)
        .arg("doctor")
        .current_dir(git_path)
        .env("PATH", common::hermetic_path())
        .assert()
        .success(); // must exit 0 regardless of compiled_commit value
}

// ============================================================================
// Dev-pinned hooks: the commit-gate waiver
// ============================================================================

/// The floor under the three tests below: the installed hook must record a
/// commit that `hook_is_current` can actually compare.
///
/// Three of the four dev-pin tests in this section skip themselves when the
/// installed script says `export SKIM_HOOK_COMMIT=unknown`, and the skip is
/// correct — a build with no embedded commit has no gate for a waiver to act on.
/// What it is not is visible: Rust has no skip verdict, so a bare `return;`
/// reports as a pass, and `SKIM_GIT_COMMIT` falls back to `"unknown"` whenever
/// `build.rs` cannot run `git rev-parse`. The security test for the waiver, its
/// control and the positive case then all disappear at once and the report shows
/// three passes.
///
/// This test has no skip path, which is the whole point: whatever retires the
/// three — a hook template that stops stamping a commit, or a build that loses
/// its git metadata — fails here by name instead of passing silently three times.
/// A source-tarball build with no `.git` will therefore fail this test; that is
/// the intended signal, not a false positive, because on such a build the
/// ADR-019 coverage genuinely is not running.
#[test]
fn hook_script_records_a_resolvable_commit_so_the_dev_tests_are_not_skipped() {
    let home = TempDir::new().unwrap();
    let home = home.path();

    std::fs::create_dir_all(home.join(".claude")).unwrap();
    do_sandboxed_init(home);

    let script =
        std::fs::read_to_string(hook_script_path(home)).expect("hook script must exist after init");

    assert!(
        script.contains("export SKIM_HOOK_COMMIT="),
        "the installed hook must stamp a commit pin at all — without it there is \
         no commit for `skim doctor` to compare:\n{script}"
    );
    assert!(
        !script.contains("export SKIM_HOOK_COMMIT=unknown"),
        "the installed hook records `unknown` as its commit, which makes \
         `age_hook_script` return false and silently retires the three dev-pin \
         tests in this section. Either this build lost its embedded commit or the \
         hook template stopped stamping one:\n{script}"
    );
}

/// THE security test for the waiver: a dev declaration on a script whose
/// manifest is absent must NOT waive the commit gate.
///
/// This is the only route a hand-edited script has to the currency branch at
/// all. Editing the script alone yields `Tampered`, which `hook_status_line`
/// returns early on — but `NoManifest` deliberately FALLS THROUGH to the pin and
/// currency checks, and deleting `skim-claude-code.sha256` is what produces it.
/// PF-016 records that `Tampered` → `NoManifest` downgrade as hardening that was
/// rejected twice and left open, so anyone who can write the hook file can reach
/// this branch. If the waiver were gated on "not `Tampered`" rather than on
/// `Verified` specifically, those same two edits would buy a self-asserted
/// exemption from the check that says which build is running.
#[test]
fn test_doctor_dev_marker_without_manifest_does_not_waive_commit_gate() {
    let home = TempDir::new().unwrap();
    let home = home.path();

    std::fs::create_dir_all(home.join(".claude")).unwrap();
    do_sandboxed_init(home);

    if !age_hook_script(home, true) {
        // A bare `return;` is a PASS in the test report, so say so on stderr:
        // this is the security case for the waiver, and its absence must be
        // readable rather than inferred from a green run.
        eprintln!(
            "SKIPPED test_doctor_dev_marker_without_manifest_does_not_waive_commit_gate: \
             the build embeds no commit (SKIM_HOOK_COMMIT=unknown), so there is no \
             commit gate for the waiver to act on"
        );
        return;
    }
    // The downgrade: delete the sidecar so integrity reads NoManifest.
    std::fs::remove_file(manifest_path(home)).unwrap();

    common::skim_sandboxed(home)
        .arg("doctor")
        .current_dir(home)
        .env("PATH", common::hermetic_path())
        .assert()
        .failure() // exit 1 — the stale commit is still drift
        .stdout(predicates::prelude::predicate::str::contains(
            "commit mismatch",
        ));
}

/// The control for the test above, and the one that proves the aging is real: a
/// stale commit with a VERIFIED manifest and NO dev declaration still exits 1.
///
/// Without this, the negative test could be passing because `age_hook_script`
/// never produced a stale state, and the positive test below could be passing
/// because the manifest re-stamp alone silences the currency branch.
#[test]
fn test_doctor_stale_commit_without_dev_marker_is_still_drift() {
    let home = TempDir::new().unwrap();
    let home = home.path();

    std::fs::create_dir_all(home.join(".claude")).unwrap();
    do_sandboxed_init(home);

    if !age_hook_script(home, false) {
        eprintln!(
            "SKIPPED test_doctor_stale_commit_without_dev_marker_is_still_drift: \
             the build embeds no commit (SKIM_HOOK_COMMIT=unknown), so the script \
             cannot be aged"
        );
        return;
    }
    if !restamp_manifest(home) {
        eprintln!(
            "SKIPPED test_doctor_stale_commit_without_dev_marker_is_still_drift: \
             neither sha256sum nor shasum is on PATH, so the manifest cannot be \
             re-stamped over the aged script"
        );
        return;
    }

    common::skim_sandboxed(home)
        .arg("doctor")
        .current_dir(home)
        .env("PATH", common::hermetic_path())
        .assert()
        .failure() // exit 1 — a verified manifest does not waive anything by itself
        .stdout(predicates::prelude::predicate::str::contains(
            "commit mismatch",
        ));
}

/// The waiver, end to end: a dev declaration on a script whose manifest VERIFIES
/// makes a stale commit stop contributing to exit 1.
///
/// Differs from the control above by exactly one line in the script, so the
/// change in verdict is attributable to the declaration and nothing else. This
/// is the acquisition-path proof for the waiver — `hook_is_current`'s own unit
/// table says the predicate is right, and says nothing about whether the CLI
/// ever reaches it with real inputs (PF-015).
#[test]
fn test_doctor_dev_marker_with_verified_manifest_waives_commit_gate() {
    let home = TempDir::new().unwrap();
    let home = home.path();

    std::fs::create_dir_all(home.join(".claude")).unwrap();
    do_sandboxed_init(home);

    if !age_hook_script(home, true) {
        eprintln!(
            "SKIPPED test_doctor_dev_marker_with_verified_manifest_waives_commit_gate: \
             the build embeds no commit (SKIM_HOOK_COMMIT=unknown), so the script \
             cannot be aged"
        );
        return;
    }
    if !restamp_manifest(home) {
        eprintln!(
            "SKIPPED test_doctor_dev_marker_with_verified_manifest_waives_commit_gate: \
             neither sha256sum nor shasum is on PATH, so the manifest cannot be \
             re-stamped over the aged script"
        );
        return;
    }

    let out = common::skim_sandboxed(home)
        .arg("doctor")
        .current_dir(home)
        .env("PATH", common::hermetic_path())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(
        out.status.success(),
        "a dev-pinned, manifest-verified hook must not exit 1 for a stale commit, got:\n{stdout}"
    );
    assert!(
        !stdout.contains("commit mismatch"),
        "the commit gate must be waived, not merely demoted in the exit code:\n{stdout}"
    );
    // The waiver is scoped to the commit: the hook is still reported, still
    // pinned, and the REAL commit it was installed at is still printed, so the
    // age of a dev install stays visible (ADR-014 keeps the real SHA on purpose).
    assert!(
        stdout.contains(STALE_COMMIT),
        "the installed commit must still be reported, not hidden by the waiver:\n{stdout}"
    );
}

/// `skim init --dev` end to end, through the flag rather than a hand-edited
/// script: the installed hook must declare dev mode and `skim doctor` must
/// render it as `dev-pinned`, never as `✓`.
///
/// `current_dir(home)` keeps the old-hook cleanup of `skim init` out of the
/// repository the test runs from — with no `.git` above the sandbox it finds no
/// project root and rewrites no hook.
#[test]
fn test_doctor_renders_a_dev_flag_install_as_dev_pinned() {
    let home = TempDir::new().unwrap();
    let home = home.path();

    std::fs::create_dir_all(home.join(".claude")).unwrap();
    common::skim_sandboxed(home)
        .args([
            "init",
            "--dev",
            "--agent",
            "claude-code",
            "--no-guidance",
            "--no-wrappers",
        ])
        .current_dir(home)
        .env("PATH", common::hermetic_path())
        .assert()
        .success();

    let script = std::fs::read_to_string(hook_script_path(home)).unwrap();
    assert!(
        script.contains(DEV_MARKER_LINE),
        "`--dev` must write the declaration into the installed script:\n{script}"
    );
    assert!(
        !script.contains("export SKIM_HOOK_COMMIT=dev"),
        "the commit field must keep the REAL build identity (ADR-014):\n{script}"
    );

    let out = common::skim_sandboxed(home)
        .arg("doctor")
        .current_dir(home)
        .env("PATH", common::hermetic_path())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);

    // The one-line CI guard: `skim doctor | grep dev-pinned`.
    assert!(
        stdout.contains("dev-pinned"),
        "doctor must name a dev install as such:\n{stdout}"
    );
    let hook_line = stdout
        .lines()
        .find(|l| l.contains("claude-code") && l.contains("installed"))
        .unwrap_or_else(|| panic!("doctor must report the claude-code hook:\n{stdout}"));
    assert!(
        hook_line.contains('⚠') && !hook_line.contains('✓'),
        "a dev install must not masquerade as a clean one: {hook_line}"
    );
    // Both SHAs on the line: the one the install froze and the one the running
    // binary was built from. Their distance is how old the dev install is.
    assert!(
        hook_line.contains("binary commit"),
        "the running binary's commit must appear beside the installed one: {hook_line}"
    );
}

// ============================================================================
// Wrapper drift detection — Item 2 (#488)
// ============================================================================

/// When a wrapper symlink points at a DIFFERENT binary than the one running,
/// `skim doctor` must exit 1 and name the mismatch.
///
/// Setup:
///  1. Copy the test binary to `<tmp>/old-install/skim` — filename stays `skim`
///     so the stem check (`stem == "skim"`) passes, but the directory differs,
///     so the canonical path comparison detects a mismatch.
///  2. Install wrappers using the COPY (so the symlinks point to copy_path).
///  3. Run doctor from the ORIGINAL binary: same version/commit, different
///     canonical path → wrapper target mismatch → exit 1.
///
/// Both init and doctor invocations route through `skim_sandboxed_with_bin`
/// (the single authoritative sandbox env-var block) to satisfy PF-017.
#[cfg(unix)]
#[test]
fn test_doctor_exits_1_on_wrapper_target_mismatch() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();

    std::fs::create_dir_all(home.join(".claude")).unwrap();

    let original_bin = common::skim_bin();
    // Place the copy in a subdirectory named `old-install` so the filename stays
    // `skim` (stem == "skim" passes the doctor stem check) but the canonical path
    // differs from the running binary → triggers "wrapper target mismatch".
    let old_install_dir = home.join("old-install");
    std::fs::create_dir_all(&old_install_dir).unwrap();
    let copy_path = old_install_dir.join("skim");
    std::fs::copy(&original_bin, &copy_path).expect("copying the test binary must succeed");
    {
        let mut perms = std::fs::metadata(&copy_path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&copy_path, perms).unwrap();
    }

    // Install hook AND wrappers using the copy — symlinks will point to copy_path.
    //
    // Use the retry wrapper: on Linux, parallel tests can trigger ETXTBSY
    // (os error 26) when a concurrently-forked child inherits the writable fd
    // from std::fs::copy before it has exec'd and closed its O_CLOEXEC fds.
    common::skim_sandboxed_with_bin_retried(home, &copy_path, |cmd| {
        cmd.args([
            "init",
            "--agent",
            "claude-code",
            "--no-guidance",
            "--wrappers",
        ])
        .env("PATH", common::hermetic_path());
    })
    .success();

    // Verify at least one wrapper symlink was created.
    let wrappers_dir = home.join(".skim").join("bin");
    assert!(
        wrappers_dir.exists(),
        "wrapper directory must exist after init --wrappers"
    );

    // Run doctor from the ORIGINAL binary: wrapper targets point to copy_path,
    // but we are running original_bin → mismatch → exit 1.
    common::skim_sandboxed(home)
        .arg("doctor")
        .current_dir(home)
        .env("PATH", common::hermetic_path())
        .assert()
        .failure() // exit 1 — wrapper target mismatch is drift
        .stdout(predicates::prelude::predicate::str::contains(
            "wrapper target mismatch",
        ));
}

/// When all wrapper symlinks point at the SAME binary that is running, `skim
/// doctor` must exit 0 and not report any wrapper drift.
///
/// This is the "wrapper section clean" regression: the new read_link-based
/// check must not produce false positives on a correct install.
#[cfg(unix)]
#[test]
fn test_doctor_exits_0_with_correct_wrappers() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();

    std::fs::create_dir_all(home.join(".claude")).unwrap();

    // Install hook AND wrappers using the same binary that will run doctor.
    common::skim_sandboxed(home)
        .args([
            "init",
            "--agent",
            "claude-code",
            "--no-guidance",
            "--wrappers",
        ])
        .env("PATH", common::hermetic_path())
        .assert()
        .success();

    // Doctor from the same binary: wrappers point to this binary → no mismatch.
    common::skim_sandboxed(home)
        .arg("doctor")
        .current_dir(home)
        .env("PATH", common::hermetic_path())
        .assert()
        .success(); // exit 0 — correct wrappers do not produce drift
}

/// A foreign symlink in the wrappers directory (target stem != "skim"/"rskim")
/// must be reported as an advisory "foreign symlink — not installed by skim"
/// and must NOT cause `skim doctor` to exit 1.
///
/// Invariant being tested: wrapper install/uninstall only ever touches symlinks
/// whose target stem is "skim" or "rskim". A foreign symlink is reported but
/// never modified or removed. `skim doctor` reports it as advisory (warning),
/// not as drift (does not increment the mismatch counter → exit 0).
///
/// This behaviour was discovered when `test_doctor_exits_1_on_wrapper_target_mismatch`
/// used `skim-copy` as the target name: doctor correctly left it alone and exited 0.
#[cfg(unix)]
#[test]
fn test_doctor_foreign_symlink_is_advisory_not_exit_1() {
    use std::os::unix::fs::symlink;

    let tmp = TempDir::new().unwrap();
    let home = tmp.path();

    std::fs::create_dir_all(home.join(".claude")).unwrap();

    // Install hook AND wrappers so the wrappers directory is created.
    common::skim_sandboxed(home)
        .args([
            "init",
            "--agent",
            "claude-code",
            "--no-guidance",
            "--wrappers",
        ])
        .env("PATH", common::hermetic_path())
        .assert()
        .success();

    let wrappers_dir = home.join(".skim").join("bin");
    assert!(
        wrappers_dir.exists(),
        "wrapper directory must exist after init --wrappers"
    );

    // Place a foreign symlink in the wrappers dir whose target stem is NOT
    // "skim" or "rskim". Points at a well-known binary that is guaranteed to
    // exist on Unix (/bin/sh) so the target exists, but it is not a skim binary.
    let foreign_link = wrappers_dir.join("not-a-skim-tool");
    symlink("/bin/sh", &foreign_link).expect("creating foreign symlink must succeed");
    assert!(
        foreign_link.exists() || std::fs::symlink_metadata(&foreign_link).is_ok(),
        "foreign symlink must be present before doctor runs"
    );

    // Run doctor: the foreign symlink must be flagged as advisory but must NOT
    // produce a mismatch count → exit 0.
    let out = common::skim_sandboxed(home)
        .arg("doctor")
        .current_dir(home)
        .env("PATH", common::hermetic_path())
        .output()
        .unwrap();

    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(
        out.status.success(),
        "skim doctor must exit 0 when only foreign symlinks are present, got:\n{stdout}"
    );
    assert!(
        stdout.contains("foreign symlink — not installed by skim"),
        "doctor must report the foreign symlink as advisory, got:\n{stdout}"
    );

    // The foreign symlink must NOT have been removed or modified.
    assert!(
        std::fs::symlink_metadata(&foreign_link).is_ok(),
        "doctor must not remove the foreign symlink"
    );
    let target = std::fs::read_link(&foreign_link).expect("foreign symlink must still be readable");
    assert_eq!(
        target,
        std::path::Path::new("/bin/sh"),
        "doctor must not modify the foreign symlink target"
    );
}

// ============================================================================
// Old search data (skim 2.x)
// ============================================================================

/// The block that skim 2.x wrote into the search hooks.
const OLD_SEARCH_BLOCK: &str =
    "# skim-search-start\nskim search --update 2>/dev/null &\n# skim-search-end\n";

/// `skim doctor` reports old search hooks and old index data as advisory notes.
/// It sets no drift verdict, changes no exit code, and writes nothing.
///
/// The repository is a fake one in the sandbox home (an empty `.git/hooks` is
/// enough for the project-root walk). The same `doctor` run before the old data
/// exists is the baseline for the exit code and the status line.
#[test]
fn test_doctor_reports_old_search_data_as_advisory_with_no_exit_change() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    let project = home.join("repo");
    let hooks = project.join(".git").join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    let run_doctor = || {
        common::skim_sandboxed(home)
            .arg("doctor")
            .current_dir(&project)
            .env("PATH", common::hermetic_path())
            .output()
            .unwrap()
    };

    let clean = run_doctor();
    let clean_stdout = String::from_utf8_lossy(&clean.stdout).into_owned();
    assert!(
        !clean_stdout.contains("Old search"),
        "no old data yet, so no note:\n{clean_stdout}"
    );

    // The old hooks, with a foreign line, and one old index folder of 2,000,000 bytes.
    let hook_text = format!("#!/bin/sh\necho mine\n{OLD_SEARCH_BLOCK}");
    std::fs::write(hooks.join("post-commit"), &hook_text).unwrap();
    let shard = home
        .join(".cache")
        .join("skim")
        .join("search")
        .join("0123456789abcdef");
    std::fs::create_dir_all(&shard).unwrap();
    std::fs::write(shard.join("index.skpost"), vec![b'x'; 2_000_000]).unwrap();

    let found = run_doctor();
    let found_stdout = String::from_utf8_lossy(&found.stdout).into_owned();

    assert!(
        found_stdout.contains("Old search git hooks: found in"),
        "the old hook block must be reported:\n{found_stdout}"
    );
    assert!(
        found_stdout.contains("run skim init (it needs an installed agent"),
        "the note must name the remedy:\n{found_stdout}"
    );
    assert!(
        found_stdout.contains("Old search index data: 1 folders, 2.0 MB in"),
        "the old index data must be reported with its size:\n{found_stdout}"
    );
    assert!(
        found_stdout.contains("run skim --clear-cache"),
        "the note must name the remedy:\n{found_stdout}"
    );
    assert_eq!(
        found.status.code(),
        clean.status.code(),
        "an advisory note must not change the exit code"
    );
    let status_line = |text: &str| {
        text.lines()
            .find(|line| line.starts_with("Status:"))
            .map(str::to_string)
    };
    assert_eq!(status_line(&found_stdout), status_line(&clean_stdout));

    // Doctor only reports: the hook and the index file are as they were.
    assert_eq!(
        std::fs::read_to_string(hooks.join("post-commit")).unwrap(),
        hook_text
    );
    assert_eq!(
        std::fs::metadata(shard.join("index.skpost")).unwrap().len(),
        2_000_000
    );
}

/// The doctor line for old search hooks names `skim init` first. It names
/// `skim init --uninstall` only as the way to remove skim completely, because that
/// command takes skim out of every agent. It also says that `skim init` changes
/// nothing when no agent is installed.
#[test]
fn test_doctor_old_search_hooks_line_names_skim_init_before_uninstall() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    let project = home.join("repo");
    let hooks = project.join(".git").join("hooks");
    std::fs::create_dir_all(&hooks).unwrap();
    std::fs::write(hooks.join("post-merge"), OLD_SEARCH_BLOCK).unwrap();

    let output = common::skim_sandboxed(home)
        .arg("doctor")
        .current_dir(&project)
        .env("PATH", common::hermetic_path())
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();

    let line = stdout
        .lines()
        .find(|line| line.contains("Old search git hooks"))
        .unwrap_or_else(|| panic!("the old hook block must be reported:\n{stdout}"));
    let first_init = line.find("skim init").expect("the line names skim init");
    let uninstall = line
        .find("skim init --uninstall")
        .expect("the line names the way to remove skim completely");
    assert_ne!(
        first_init, uninstall,
        "skim init must come before skim init --uninstall:\n{line}"
    );
    assert!(
        line.contains("it needs an installed agent; with none it changes nothing"),
        "the line must say what skim init does with no agent:\n{line}"
    );
    assert!(
        line.contains("To remove skim completely, run skim init --uninstall"),
        "the line must name --uninstall as the way to remove skim:\n{line}"
    );
}

/// A cache folder that cannot be inspected must not look like a cache folder
/// without old data. `skim doctor` says that it could not read the folder, as an
/// advisory note: the exit code and the status line do not change.
#[test]
fn test_doctor_says_when_the_old_search_folder_cannot_be_read() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    let project = home.join("repo");
    std::fs::create_dir_all(project.join(".git").join("hooks")).unwrap();
    // A file where the cache folder should be: `<cache>/search` cannot be inspected.
    let broken_cache = home.join("cache-is-a-file");
    std::fs::write(&broken_cache, b"not a folder").unwrap();
    let run_doctor = |cache: Option<&std::path::Path>| {
        let mut cmd = common::skim_sandboxed(home);
        cmd.arg("doctor")
            .current_dir(&project)
            .env("PATH", common::hermetic_path());
        if let Some(cache) = cache {
            cmd.env("SKIM_CACHE_DIR", cache);
        }
        cmd.output().unwrap()
    };

    let baseline = run_doctor(None);
    let broken = run_doctor(Some(&broken_cache));
    let broken_stdout = String::from_utf8_lossy(&broken.stdout).into_owned();

    assert!(
        broken_stdout.contains("Old search index data: could not read")
            && broken_stdout.contains("check the folder by hand"),
        "an unreadable folder must be reported:\n{broken_stdout}"
    );
    assert_eq!(
        broken.status.code(),
        baseline.status.code(),
        "an advisory note must not change the exit code"
    );
}

// ============================================================================
// Guidance files
// ============================================================================

/// A skim block of a version that no binary has.
const STALE_BLOCK: &str = "<!-- skim-start v0.0.1 -->\nold text\n<!-- skim-end -->\n";

/// A block of this version with text that this skim does not write.
fn changed_block() -> String {
    format!(
        "<!-- skim-start v{} -->\nedited by hand\n<!-- skim-end -->\n",
        env!("CARGO_PKG_VERSION")
    )
}

/// A start marker with no end marker.
const BROKEN_BLOCK: &str = "<!-- skim-start v0.0.1 -->\nno end marker\n";

/// Upper bound for one `skim doctor` run. A healthy run takes well under a second.
const DOCTOR_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(20);

fn write_file(path: &std::path::Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// Run `skim doctor` in the sandbox `home` with `cwd` as the working folder.
/// Returns stdout and the exit code. The run fails when it does not finish.
fn doctor_in(home: &std::path::Path, cwd: &std::path::Path) -> (String, i32) {
    let output = common::skim_sandboxed(home)
        .arg("doctor")
        .current_dir(cwd)
        .env("PATH", common::hermetic_path())
        .timeout(DOCTOR_TIMEOUT)
        .output()
        .expect("doctor must finish within the timeout");
    (
        String::from_utf8_lossy(&output.stdout).into_owned(),
        output.status.code().unwrap_or(-1),
    )
}

/// The lines under the Guidance heading, up to the blank line that ends them.
fn guidance_section(stdout: &str) -> Vec<&str> {
    stdout
        .lines()
        .skip_while(|line| !line.starts_with("Guidance"))
        .skip(1)
        .take_while(|line| !line.is_empty())
        .collect()
}

/// The output of doctor without the Guidance section and the blank line after it.
fn without_guidance_section(stdout: &str) -> String {
    let mut out = String::new();
    let mut skipping = false;
    for line in stdout.lines() {
        if line.starts_with("Guidance") {
            skipping = true;
        } else if skipping {
            skipping = !line.is_empty();
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// The one section line that holds `needle`. The run fails when none or several do.
fn line_with<'a>(section: &[&'a str], needle: &str) -> &'a str {
    let hits: Vec<&&str> = section
        .iter()
        .filter(|line| line.contains(needle))
        .collect();
    assert_eq!(hits.len(), 1, "one line must hold {needle:?}: {section:#?}");
    hits[0]
}

/// Doctor prints one Guidance line for each file that holds a skim block, in the
/// global and the project scope. Each line has a state, and each remedy names the
/// scope. A file that two agents read is one line.
#[test]
fn test_doctor_lists_each_guidance_file_with_its_state_and_a_remedy_that_names_the_scope() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    let project = home.join("proj");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    // A current global file, written by skim itself.
    common::skim_sandboxed(home)
        .args(["init", "--agent", "claude-code", "--no-wrappers"])
        .current_dir(home)
        .env("PATH", common::hermetic_path())
        .assert()
        .success();
    write_file(&home.join(".gemini/GEMINI.md"), STALE_BLOCK);
    write_file(&project.join("GEMINI.md"), &changed_block());
    write_file(&project.join("AGENTS.md"), STALE_BLOCK);
    write_file(&project.join(".cursor/rules/skim.mdc"), BROKEN_BLOCK);

    let (stdout, code) = doctor_in(home, &project);

    let section = guidance_section(&stdout);
    let version = env!("CARGO_PKG_VERSION");
    let claude = home.join(".claude/CLAUDE.md");
    assert_eq!(
        line_with(&section, "claude-code"),
        format!(
            "  ✓ claude-code  {}  current (v{version})",
            claude.display()
        )
    );
    let gemini = home.join(".gemini/GEMINI.md");
    assert_eq!(
        line_with(&section, &gemini.display().to_string()),
        format!(
            "  ⚠ gemini  {}  stale (v0.0.1, binary v{version}) — run `skim init --agent gemini`",
            gemini.display()
        )
    );
    assert_eq!(
        line_with(&section, "changed"),
        format!(
            "  ⚠ gemini  GEMINI.md  changed (v{version} marker, text differs from what this \
             skim writes) — run `skim init --project --agent gemini` in this folder to \
             replace it; review the diff before a commit"
        )
    );
    assert_eq!(
        line_with(&section, "AGENTS.md"),
        format!(
            "  ⚠ codex, crush  AGENTS.md  stale (v0.0.1, binary v{version}) \
             — run `skim init --project --agent codex` in this folder"
        )
    );
    assert_eq!(
        line_with(&section, "skim.mdc"),
        "  ⚠ cursor  .cursor/rules/skim.mdc  broken marker (skim-start without skim-end) \
         — fix the markers by hand, then run `skim init --project --agent cursor` in this folder"
    );
    assert_eq!(section.len(), 5, "{section:#?}");
    assert_eq!(code, 0, "{stdout}");
}

/// The section sits between the Hooks and the Wrappers sections.
#[test]
fn test_doctor_prints_the_guidance_section_after_hooks_and_before_wrappers() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();

    let (stdout, _) = doctor_in(home, home);

    let hooks = stdout.find("\nHooks\n").expect("hooks section");
    let guidance = stdout
        .find("\nGuidance  (notes only; they never change the exit code)\n")
        .expect("guidance section");
    let wrappers = stdout.find("\nWrappers").expect("wrappers section");
    assert!(hooks < guidance && guidance < wrappers, "{stdout}");
}

/// With no hook and no guidance file, the section still prints and says so.
#[test]
fn test_doctor_says_when_it_finds_no_guidance_and_no_hook_exists() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();

    let (stdout, code) = doctor_in(home, home);

    assert_eq!(
        guidance_section(&stdout),
        vec!["  –  no skim guidance found"]
    );
    assert_eq!(code, 0, "{stdout}");
}

/// Stale, changed and broken guidance and a file that cannot be checked give
/// the exit code and the rest of the output that no guidance gives. The section
/// is a note.
#[test]
fn test_doctor_guidance_notes_change_neither_the_exit_code_nor_any_other_section() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    let project = home.join("proj");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    do_sandboxed_init(home);
    let (baseline, baseline_code) = doctor_in(home, &project);
    assert_eq!(baseline_code, 0, "{baseline}");

    write_file(&home.join(".claude/CLAUDE.md"), STALE_BLOCK);
    write_file(&home.join(".gemini/GEMINI.md"), &changed_block());
    write_file(&project.join("GEMINI.md"), BROKEN_BLOCK);
    write_file(&project.join("AGENTS.md"), &"x".repeat(1_048_577));
    let (with_notes, code) = doctor_in(home, &project);

    assert!(
        guidance_section(&with_notes).len() >= 4,
        "the notes must print:\n{with_notes}"
    );
    assert_eq!(code, baseline_code, "{with_notes}");
    assert!(
        with_notes.contains("Status: HEALTHY — exit 0"),
        "{with_notes}"
    );
    assert_eq!(
        without_guidance_section(&with_notes),
        without_guidance_section(&baseline),
        "no other section may change"
    );
}

/// A Codex file has no hook to install, and doctor still lists it.
#[test]
fn test_doctor_lists_the_guidance_file_of_an_agent_that_has_no_hook() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    write_file(&home.join(".codex/AGENTS.md"), STALE_BLOCK);

    let (stdout, code) = doctor_in(home, home);

    let section = guidance_section(&stdout);
    assert_eq!(
        line_with(&section, "codex"),
        format!(
            "  ⚠ codex  {}  stale (v0.0.1, binary v{}) — run `skim init --agent codex`",
            home.join(".codex/AGENTS.md").display(),
            env!("CARGO_PKG_VERSION")
        )
    );
    assert_eq!(code, 0, "{stdout}");
}

/// Each guidance-only agent file that skim wrote is listed. A stale one gets the
/// plain `skim init` remedy, because a target has no `--agent` value.
#[test]
fn test_doctor_lists_each_guidance_only_target_file() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    for root in [".kiro", ".roo", ".cline", ".augment", ".devin"] {
        std::fs::create_dir_all(home.join(root)).unwrap();
    }
    common::skim_sandboxed(home)
        .args(["init", "--no-wrappers"])
        .current_dir(home)
        .env("PATH", common::hermetic_path())
        .assert()
        .success();
    write_file(&home.join(".roo/rules/skim.md"), STALE_BLOCK);

    let (stdout, code) = doctor_in(home, home);

    let section = guidance_section(&stdout);
    let version = env!("CARGO_PKG_VERSION");
    for (name, file) in [
        ("Kiro", ".kiro/steering/skim.md"),
        ("Cline", ".cline/rules/skim.md"),
        ("Augment", ".augment/rules/skim.md"),
        ("Windsurf", ".devin/rules/skim.md"),
    ] {
        assert_eq!(
            line_with(&section, &format!("{name}  ")),
            format!(
                "  ✓ {name}  {}  current (v{version})",
                home.join(file).display()
            )
        );
    }
    assert_eq!(
        line_with(&section, "Roo Code"),
        format!(
            "  ⚠ Roo Code  {}  stale (v0.0.1, binary v{version}) — run `skim init`",
            home.join(".roo/rules/skim.md").display()
        )
    );
    assert_eq!(section.len(), 5, "{section:#?}");
    assert_eq!(code, 0, "{stdout}");
}

/// A marker that is not a version prints as "unrecognized", filtered, and never
/// as a version. A control byte in it does not reach the terminal.
#[test]
fn test_doctor_prints_a_marker_that_is_not_a_version_as_unrecognized_and_filtered() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    write_file(
        &home.join(".gemini/GEMINI.md"),
        "<!-- skim-start v3.0.1\u{1b}[2J -->\nold\n<!-- skim-end -->\n",
    );
    write_file(
        &home.join(".claude/CLAUDE.md"),
        &format!(
            "<!-- skim-start v{} -->\nold\n<!-- skim-end -->\n",
            "9".repeat(200)
        ),
    );

    let (stdout, code) = doctor_in(home, home);

    let section = guidance_section(&stdout);
    let gemini = line_with(&section, "gemini");
    assert!(
        gemini.contains("unrecognized marker \"v3.0.1?[2J -->\" — run `skim init --agent gemini`"),
        "{gemini}"
    );
    let claude = line_with(&section, "claude-code");
    assert!(
        claude.contains(&format!("unrecognized marker \"v{}\"", "9".repeat(63))),
        "a marker of 200 characters must be cut to 64: {claude}"
    );
    assert!(
        !section.iter().any(|line| line.contains("stale (")),
        "{section:#?}"
    );
    assert!(
        !stdout.contains('\u{1b}'),
        "no escape byte may reach stdout"
    );
    assert_eq!(code, 0, "{stdout}");
}

/// A FIFO at a project instruction path is skipped with no hang. Doctor says it
/// did not check the file, and the FIFO stays a FIFO.
#[cfg(unix)]
#[test]
fn test_doctor_skips_a_fifo_instruction_file_without_hanging() {
    use std::os::unix::fs::FileTypeExt as _;

    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    let project = home.join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let fifo = project.join("CLAUDE.md");
    let name = std::ffi::CString::new(fifo.as_os_str().as_encoded_bytes()).unwrap();
    // SAFETY: the path is NUL-terminated and the mode is valid for mkfifo.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);

    let (stdout, code) = doctor_in(home, &project);

    assert_eq!(
        guidance_section(&stdout),
        vec!["  ⚠ claude-code  CLAUDE.md  not checked (not a regular file)"]
    );
    assert_eq!(code, 0, "{stdout}");
    assert!(
        std::fs::symlink_metadata(&fifo)
            .unwrap()
            .file_type()
            .is_fifo()
    );
}

/// A project link that leaves the project is not followed. Doctor says it did
/// not check the file, and the file outside the project is not changed.
#[cfg(unix)]
#[test]
fn test_doctor_does_not_follow_a_project_link_that_leaves_the_project() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    let project = home.join("proj");
    std::fs::create_dir_all(&project).unwrap();
    let outside = home.join("outside.md");
    std::fs::write(&outside, STALE_BLOCK).unwrap();
    std::os::unix::fs::symlink(&outside, project.join("CLAUDE.md")).unwrap();

    let (stdout, code) = doctor_in(home, &project);

    assert_eq!(
        guidance_section(&stdout),
        vec!["  ⚠ claude-code  CLAUDE.md  not checked (it leads outside this folder)"]
    );
    assert_eq!(code, 0, "{stdout}");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), STALE_BLOCK);
}

/// A relative config-folder variable gives a "not checked" line that names the
/// variable. Doctor does not read a file in the working folder instead.
#[test]
fn test_doctor_names_a_relative_config_folder_variable_it_did_not_check() {
    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    write_file(&home.join("relative-claude/CLAUDE.md"), STALE_BLOCK);

    let output = common::skim_sandboxed(home)
        .arg("doctor")
        .current_dir(home)
        .env("CLAUDE_CONFIG_DIR", "relative-claude")
        .env("PATH", common::hermetic_path())
        .timeout(DOCTOR_TIMEOUT)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();

    assert_eq!(
        guidance_section(&stdout),
        vec![
            "  ⚠ claude-code  relative-claude/CLAUDE.md  \
             not checked (CLAUDE_CONFIG_DIR is not an absolute path)"
        ]
    );
}

/// Doctor writes nothing. With stale, changed, broken and unchecked guidance in
/// place, every file and folder under the home and the project keeps its bytes,
/// and no file appears.
#[test]
fn test_doctor_leaves_every_instruction_file_and_folder_unchanged() {
    fn snapshot(dir: &std::path::Path) -> std::collections::BTreeMap<String, Option<Vec<u8>>> {
        let mut out = std::collections::BTreeMap::new();
        let mut pending = vec![dir.to_path_buf()];
        while let Some(folder) = pending.pop() {
            for entry in std::fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                let name = path
                    .strip_prefix(dir)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                let meta = std::fs::symlink_metadata(&path).unwrap();
                if meta.is_dir() {
                    out.insert(name, None);
                    pending.push(path);
                } else if meta.is_file() {
                    out.insert(name, Some(std::fs::read(&path).unwrap()));
                } else {
                    out.insert(name, None);
                }
            }
        }
        out
    }

    let tmp = TempDir::new().unwrap();
    let home = tmp.path();
    let project = home.join("proj");
    std::fs::create_dir_all(home.join(".kiro")).unwrap();
    std::fs::create_dir_all(&project).unwrap();
    write_file(&home.join(".claude/CLAUDE.md"), STALE_BLOCK);
    write_file(&home.join(".gemini/GEMINI.md"), &changed_block());
    write_file(&home.join(".kiro/steering/skim.md"), STALE_BLOCK);
    write_file(&project.join("GEMINI.md"), BROKEN_BLOCK);
    write_file(&project.join("AGENTS.md"), STALE_BLOCK);
    write_file(&project.join(".cursor/rules/skim.mdc"), STALE_BLOCK);
    let before = snapshot(home);

    let (stdout, _) = doctor_in(home, &project);

    assert!(guidance_section(&stdout).len() >= 6, "{stdout}");
    // The analytics and cache folders live under the home; doctor may read them.
    let after = snapshot(home);
    let changed: Vec<&String> = after
        .keys()
        .chain(before.keys())
        .filter(|name| before.get(*name) != after.get(*name))
        .collect();
    assert!(changed.is_empty(), "doctor changed: {changed:?}");
}
