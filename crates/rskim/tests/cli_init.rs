//! Integration tests for `skim init` and `skim rewrite --hook` (#44).
//!
//! # Hermeticity
//!
//! `skim init`, `skim init --uninstall` and `skim doctor` are an installer and
//! an uninstaller, so a test that runs them against the developer's real `$HOME`
//! does not merely read state — it *deletes* state. A global `--uninstall` with
//! no `--agent` removes wrapper symlinks from `~/.skim/bin` and guidance files
//! from `~/.gemini` and `~/.copilot` for every configured agent (PF-017).
//!
//! `skim init` and `skim init --uninstall` also walk ancestors of the process
//! working directory for a project root and take the old search block out of
//! that repository's `post-commit`, `post-merge` and `post-checkout` hooks, so an
//! invocation left at the cwd cargo supplies rewrites hooks of the skim clone
//! this test binary was built from. That axis belongs to no environment variable
//! and is closed in the sandbox builder itself.
//!
//! Every invocation in this file is therefore built by [`Sandbox`], which owns a
//! `TempDir` and routes through `common::skim_sandboxed`. The convention is not
//! left to memory — three guards turn it into a failure:
//!
//! - [`test_every_invocation_in_this_file_is_sandboxed`] scans this file's own
//!   source for unsandboxed constructors and for the cwd pin;
//! - [`test_every_init_test_file_is_sandboxed`] scans every installer test file
//!   ([`INSTALLER_TEST_PREFIXES`] — `cli_init*` and `cli_integrity*`), so a
//!   sibling cannot escape the convention this file documents;
//! - [`test_sandbox_env_block_classifies_every_env_var_the_binary_reads`] scans
//!   every crate linked into the `skim` binary and fails when a newly-added env
//!   read has no sandbox entry.
//!
//! Non-interactive tests pass `--yes`.

use assert_cmd::Command;
use predicates::prelude::*;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use tempfile::TempDir;
mod common;

// ============================================================================
// Sandbox — the only way to build a skim invocation in this file
// ============================================================================

/// A `TempDir` home plus the env block that confines a `skim` invocation to it.
///
/// Holding the `TempDir` inside the sandbox is what makes the confinement hard
/// to get wrong: a command cannot be built without a live sandbox, and the
/// sandbox cannot outlive the directory its env block points at. Every config
/// directory, cache directory and wrapper directory the child process resolves
/// lands under [`Sandbox::home`].
struct Sandbox {
    home: TempDir,
}

impl Sandbox {
    /// A sandbox with no agent config directory pre-created.
    ///
    /// Use for invocations that never reach agent detection (`--help`,
    /// `rewrite --hook`) or that create the directories they need themselves.
    fn bare() -> Self {
        Self {
            home: TempDir::new().expect("failed to create sandbox home"),
        }
    }

    /// A sandbox with `.claude/` already present — the common case.
    ///
    /// `detect_installed_agents()` in override mode only considers an agent
    /// whose override path is an existing directory (`p.is_dir()`), so a
    /// missing `.claude/` silently reduces an auto-detect install to a no-op.
    fn new() -> Self {
        let sandbox = Self::bare();
        sandbox.claude_config();
        sandbox
    }

    /// The sandbox home — `$HOME` for every invocation this sandbox builds.
    fn home(&self) -> &std::path::Path {
        self.home.path()
    }

    /// Create and return an agent config directory inside the sandbox.
    ///
    /// `dot_dir` must match the relative path the sandbox env block assigns to
    /// that agent's override variable (`common::SANDBOX_REDIRECTED_VARS`).
    fn config_dir(&self, dot_dir: &str) -> std::path::PathBuf {
        let path = self.home().join(dot_dir);
        fs::create_dir_all(&path).expect("failed to create sandbox config dir");
        path
    }

    /// `$CLAUDE_CONFIG_DIR` for invocations this sandbox builds.
    fn claude_config(&self) -> std::path::PathBuf {
        self.config_dir(".claude")
    }

    /// `$SKIM_CACHE_DIR` for invocations this sandbox builds — where `hook.log`
    /// and the force-raw sidecars land.
    fn cache_dir(&self) -> std::path::PathBuf {
        self.config_dir(".cache/skim")
    }

    /// Create and return a working directory for a `--project` install.
    fn project_dir(&self, name: &str) -> std::path::PathBuf {
        let path = self.home().join(name);
        fs::create_dir_all(&path).expect("failed to create sandbox project dir");
        path
    }

    /// Build a `skim` invocation confined to this sandbox.
    ///
    /// This is the single call site of `common::skim_sandboxed` in this file,
    /// and the guard test asserts it stays that way.
    ///
    /// The cwd pin is deliberate redundancy, not an oversight: the shared
    /// builder already sets it, and this restatement is the line
    /// [`test_every_invocation_in_this_file_is_sandboxed`] can see and pin, so
    /// the axis cannot regress in this file on its own. It is worth restating
    /// because an unpinned cwd is not a read of the developer's home directory
    /// but a write to their repository — `skim init` walks ancestors of the cwd
    /// for a project root and rewrites the git hooks in it.
    fn skim(&self) -> Command {
        let mut cmd = common::skim_sandboxed(self.home());
        cmd.current_dir(self.home());
        cmd
    }

    /// [`Sandbox::skim`] with the `init` subcommand already applied.
    fn init(&self) -> Command {
        let mut cmd = self.skim();
        cmd.arg("init");
        cmd
    }
}

/// Returns true if the hook entry references the skim-rewrite script.
fn is_skim_hook(entry: &serde_json::Value) -> bool {
    entry
        .get("hooks")
        .and_then(|h| h.as_array())
        .map(|hooks| {
            hooks.iter().any(|h| {
                h.get("command")
                    .and_then(|c| c.as_str())
                    .is_some_and(|s| s.contains("skim-rewrite"))
            })
        })
        .unwrap_or(false)
}

// ============================================================================
// Fresh install tests
// ============================================================================

#[test]
fn test_init_creates_hook_script() {
    let sandbox = Sandbox::new();
    let config = sandbox.claude_config();

    sandbox
        .init()
        .args(["--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Claude Code: hook added"));

    let hook_script = config.join("hooks/skim-rewrite.sh");
    assert!(hook_script.exists(), "Hook script should be created");

    let content = fs::read_to_string(&hook_script).unwrap();
    assert!(
        content.starts_with("#!/usr/bin/env bash"),
        "Should have shebang"
    );
    assert!(
        content.contains("SKIM_HOOK_VERSION"),
        "Should export version"
    );
    assert!(
        content.contains("rewrite --hook"),
        "Should exec rewrite --hook"
    );
    // Pinned binary format (D5): SKIM_HOOK_BINARY exec directly (no _SKIM_BIN indirection).
    assert!(
        content.contains("export SKIM_HOOK_BINARY="),
        "Hook script must export SKIM_HOOK_BINARY (pinned binary format), got:\n{content}"
    );
    assert!(
        content.contains("export SKIM_HOOK_COMMIT="),
        "Hook script must export SKIM_HOOK_COMMIT (pinned binary format), got:\n{content}"
    );
    assert!(
        !content.contains("_SKIM_BIN="),
        "Hook script must NOT set the redundant _SKIM_BIN variable (D5 removed it), got:\n{content}"
    );
    assert!(
        content.contains("exec \"$SKIM_HOOK_BINARY\" rewrite --hook"),
        "Hook script must exec via $SKIM_HOOK_BINARY directly, got:\n{content}"
    );
    // PATH fallback must be present as a safety net.
    assert!(
        content.contains("exec skim rewrite --hook"),
        "Hook script must have bare PATH fallback, got:\n{content}"
    );

    // Check executable permissions
    let perms = fs::metadata(&hook_script).unwrap().permissions();
    assert_eq!(
        perms.mode() & 0o111,
        0o111,
        "Hook script should be executable"
    );
}

#[test]
fn test_init_creates_settings_from_scratch() {
    let sandbox = Sandbox::new();
    let config = sandbox.claude_config();

    sandbox.init().args(["--yes"]).assert().success();

    let settings_path = config.join("settings.json");
    assert!(settings_path.exists(), "settings.json should be created");

    let contents = fs::read_to_string(&settings_path).unwrap();
    let json: serde_json::Value = serde_json::from_str(&contents).unwrap();

    // Verify hooks.PreToolUse exists with a skim entry
    let ptu = &json["hooks"]["PreToolUse"];
    assert!(ptu.is_array(), "PreToolUse should be an array");
    let arr = ptu.as_array().unwrap();
    assert!(!arr.is_empty(), "PreToolUse should have at least one entry");

    let skim_entry = arr.iter().find(|e| is_skim_hook(e));
    assert!(skim_entry.is_some(), "Should have a skim hook entry");
}

#[test]
fn test_init_preserves_existing_hooks() {
    let sandbox = Sandbox::new();
    let config = sandbox.claude_config();

    // Pre-populate with an existing hook
    let existing = serde_json::json!({
        "hooks": {
            "PreToolUse": [
                {
                    "matcher": "Bash",
                    "hooks": [{"type": "command", "command": "/usr/bin/other-hook", "timeout": 10}]
                }
            ]
        }
    });
    fs::write(
        config.join("settings.json"),
        serde_json::to_string_pretty(&existing).unwrap(),
    )
    .unwrap();

    sandbox.init().args(["--yes"]).assert().success();

    let contents = fs::read_to_string(config.join("settings.json")).unwrap();
    let json: serde_json::Value = serde_json::from_str(&contents).unwrap();

    let ptu = json["hooks"]["PreToolUse"].as_array().unwrap();
    assert!(
        ptu.len() >= 2,
        "Should have both existing and new hooks, got {}",
        ptu.len()
    );

    let other_exists = ptu.iter().any(|e| {
        e.get("hooks")
            .and_then(|h| h.as_array())
            .map(|hooks| {
                hooks.iter().any(|h| {
                    h.get("command")
                        .and_then(|c| c.as_str())
                        .is_some_and(|s| s.contains("other-hook"))
                })
            })
            .unwrap_or(false)
    });
    assert!(other_exists, "Existing hook should be preserved");
}

// ============================================================================
// Pinned-binary format migration
// ============================================================================

/// When an existing hook script has the current version string but still uses
/// the old bare-command format (pre-F6: only `exec skim rewrite --hook`, no
/// `SKIM_HOOK_BINARY` export), `skim init` must rewrite it to the new pinned
/// format even though the version number has not changed.
///
/// This is the core regression guard for F6 (binary path pinning).
#[test]
fn test_init_migrates_bare_command_format_to_pinned() {
    let sandbox = Sandbox::new();
    let config = sandbox.claude_config();

    // Set up hooks directory with a hook script in the OLD bare-command format
    // (no SKIM_HOOK_BINARY export). The version string matches so that version
    // alone would NOT trigger re-generation — only the absence of
    // `export SKIM_HOOK_BINARY=` must trigger the rewrite.
    let hooks_dir = config.join("hooks");
    fs::create_dir_all(&hooks_dir).unwrap();
    let hook_path = hooks_dir.join("skim-rewrite.sh");
    let current_version = env!("CARGO_PKG_VERSION");
    let old_bare_content = format!(
        "#!/usr/bin/env bash\n\
         # skim-hook v{version}\n\
         # Generated by: skim init -- do not edit manually\n\
         export SKIM_HOOK_VERSION=\"{version}\"\n\
         exec skim rewrite --hook --agent claude-code\n",
        version = current_version,
    );
    fs::write(&hook_path, &old_bare_content).unwrap();

    // Run `skim init --yes` — should detect the old bare format (missing
    // SKIM_HOOK_BINARY) and rewrite the script even though the version matches.
    sandbox
        .init()
        .args(["--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Claude Code: hook updated"));

    // The script must now export SKIM_HOOK_BINARY (F6 pinned format).
    let content = fs::read_to_string(&hook_path).unwrap();
    assert!(
        content.contains("export SKIM_HOOK_BINARY="),
        "Migrated script must export SKIM_HOOK_BINARY, got:\n{content}"
    );
    assert!(
        content.contains("exec \"$SKIM_HOOK_BINARY\" rewrite --hook"),
        "Migrated script must exec via $SKIM_HOOK_BINARY directly (D5), got:\n{content}"
    );
    assert!(
        !content.contains("_SKIM_BIN="),
        "Migrated script must not set _SKIM_BIN (D5 removed it), got:\n{content}"
    );
    // PATH fallback must still be present.
    assert!(
        content.contains("exec skim rewrite --hook"),
        "Migrated script must retain PATH fallback, got:\n{content}"
    );
}

// ============================================================================
// Idempotency
// ============================================================================

#[test]
fn test_init_idempotent_no_duplicates() {
    let sandbox = Sandbox::new();
    let config = sandbox.claude_config();

    // Run init twice
    sandbox.init().args(["--yes"]).assert().success();

    sandbox.init().args(["--yes"]).assert().success();

    let contents = fs::read_to_string(config.join("settings.json")).unwrap();
    let json: serde_json::Value = serde_json::from_str(&contents).unwrap();

    let ptu = json["hooks"]["PreToolUse"].as_array().unwrap();
    // Count skim entries
    let skim_count = ptu.iter().filter(|e| is_skim_hook(e)).count();

    assert_eq!(
        skim_count, 1,
        "Should have exactly one skim entry, not duplicates"
    );
}

#[test]
fn test_init_updates_stale_hook_version() {
    let sandbox = Sandbox::new();
    let config = sandbox.claude_config();

    // Run init once
    sandbox.init().args(["--yes"]).assert().success();

    // Manually overwrite the hook script with an old version
    let hook_path = config.join("hooks/skim-rewrite.sh");
    let old_content = "#!/usr/bin/env bash\n# skim-hook v0.0.1\nexport SKIM_HOOK_VERSION=\"0.0.1\"\nexec skim rewrite --hook\n";
    fs::write(&hook_path, old_content).unwrap();

    // Run init again — should update the script
    sandbox
        .init()
        .args(["--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains(concat!(
            "hook updated 0.0.1 to ",
            env!("CARGO_PKG_VERSION")
        )));

    // Verify new version in script
    let content = fs::read_to_string(&hook_path).unwrap();
    assert!(
        !content.contains("v0.0.1"),
        "Should have been updated from v0.0.1"
    );
}

// ============================================================================
// Settings structure
// ============================================================================

#[test]
fn test_init_hook_structure() {
    let sandbox = Sandbox::new();
    let config = sandbox.claude_config();

    sandbox.init().args(["--yes"]).assert().success();

    let contents = fs::read_to_string(config.join("settings.json")).unwrap();
    let json: serde_json::Value = serde_json::from_str(&contents).unwrap();

    let ptu = json["hooks"]["PreToolUse"].as_array().unwrap();
    let skim_entry = ptu.iter().find(|e| is_skim_hook(e)).unwrap();

    // Check structure: matcher, hooks array with type, command, timeout
    assert_eq!(skim_entry["matcher"], "Bash");
    let hooks = skim_entry["hooks"].as_array().unwrap();
    assert_eq!(hooks.len(), 1);
    assert_eq!(hooks[0]["type"], "command");
    assert_eq!(hooks[0]["timeout"], 5);
}

#[test]
fn test_init_no_permission_decision() {
    let sandbox = Sandbox::new();
    let config = sandbox.claude_config();

    sandbox.init().args(["--yes"]).assert().success();

    let contents = fs::read_to_string(config.join("settings.json")).unwrap();
    assert!(
        !contents.contains("permissionDecision"),
        "SECURITY: must never contain permissionDecision"
    );
}

// ============================================================================
// Symlinks
// ============================================================================

#[test]
fn test_init_preserves_symlinks() {
    let sandbox = Sandbox::new();
    let config = sandbox.claude_config();
    let real_dir = sandbox.home().join("real_claude");
    fs::create_dir_all(&real_dir).unwrap();

    // Create a real settings.json in the "real" location
    fs::write(real_dir.join("settings.json"), "{}").unwrap();

    // Symlink settings.json into the config dir
    std::os::unix::fs::symlink(real_dir.join("settings.json"), config.join("settings.json"))
        .unwrap();

    sandbox.init().args(["--yes"]).assert().success();

    // The symlink should still exist
    assert!(
        config.join("settings.json").is_symlink(),
        "Symlink should be preserved"
    );

    // The real file should have the hook content
    let real_contents = fs::read_to_string(real_dir.join("settings.json")).unwrap();
    assert!(
        real_contents.contains("PreToolUse"),
        "Real file should have hook content"
    );
}

// ============================================================================
// Project mode
// ============================================================================

#[test]
fn test_init_project_mode() {
    let sandbox = Sandbox::new();
    let project_dir = sandbox.project_dir("my-project");

    sandbox
        .init()
        .args(["--project", "--yes"])
        .current_dir(&project_dir)
        .assert()
        .success();

    // Should create .claude/ directory in project
    let claude_dir = project_dir.join(".claude");
    assert!(claude_dir.exists(), ".claude dir should be created");
    assert!(
        claude_dir.join("settings.json").exists(),
        "settings.json should exist"
    );
    assert!(
        claude_dir.join("hooks/skim-rewrite.sh").exists(),
        "Hook script should exist"
    );
}

// ============================================================================
// Non-interactive mode
// ============================================================================

#[test]
fn test_init_yes_flag() {
    let sandbox = Sandbox::new();

    // --yes should complete without stdin
    sandbox
        .init()
        .args(["--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Claude Code: hook added"));
}

#[test]
fn test_init_project_yes() {
    let sandbox = Sandbox::new();
    let project_dir = sandbox.project_dir("proj");

    sandbox
        .init()
        .args(["--project", "--yes"])
        .current_dir(&project_dir)
        .assert()
        .success();

    assert!(project_dir.join(".claude/settings.json").exists());
}

// ============================================================================
// Non-TTY detection
// ============================================================================

#[test]
fn test_init_non_tty_works_without_yes() {
    let sandbox = Sandbox::new();

    // Non-TTY install should succeed without --yes (non-interactive by default)
    sandbox
        .init()
        .assert()
        .success()
        .stdout(predicate::str::contains("Claude Code: hook added"));
}

// ============================================================================
// Dry-run
// ============================================================================

#[test]
fn test_init_dry_run() {
    let sandbox = Sandbox::new();
    let config = sandbox.claude_config();

    sandbox
        .init()
        .args(["--yes", "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains("[dry-run]"));

    // No files should have been created
    assert!(
        !config.join("settings.json").exists(),
        "Dry-run should not create files"
    );
    assert!(
        !config.join("hooks/skim-rewrite.sh").exists(),
        "Dry-run should not create hook script"
    );
}

// ============================================================================
// Uninstall
// ============================================================================

#[test]
fn test_init_uninstall() {
    let sandbox = Sandbox::new();
    let config = sandbox.claude_config();

    // First install
    sandbox.init().args(["--yes"]).assert().success();

    // Then uninstall
    sandbox
        .init()
        .args(["--uninstall", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Removed").or(predicate::str::contains("Deleted")));

    // Hook script should be gone
    assert!(
        !config.join("hooks/skim-rewrite.sh").exists(),
        "Hook script should be deleted"
    );

    // Settings should exist but without skim entries
    let contents = fs::read_to_string(config.join("settings.json")).unwrap();
    assert!(
        !contents.contains("skim-rewrite"),
        "Hook entry should be removed"
    );
}

#[test]
fn test_init_uninstall_preserves_other_hooks() {
    let sandbox = Sandbox::new();
    let config = sandbox.claude_config();

    // Install skim
    sandbox.init().args(["--yes"]).assert().success();

    // Manually add another hook
    let contents = fs::read_to_string(config.join("settings.json")).unwrap();
    let mut json: serde_json::Value = serde_json::from_str(&contents).unwrap();
    let ptu = json["hooks"]["PreToolUse"].as_array_mut().unwrap();
    ptu.push(serde_json::json!({
        "matcher": "Bash",
        "hooks": [{"type": "command", "command": "/usr/bin/other-hook", "timeout": 10}]
    }));
    fs::write(
        config.join("settings.json"),
        serde_json::to_string_pretty(&json).unwrap(),
    )
    .unwrap();

    // Uninstall skim
    sandbox
        .init()
        .args(["--uninstall", "--yes"])
        .assert()
        .success();

    // Other hook should remain
    let contents = fs::read_to_string(config.join("settings.json")).unwrap();
    assert!(
        contents.contains("other-hook"),
        "Other hooks should be preserved"
    );
}

/// Claude Code gets the hook under both events, and uninstall removes the skim
/// entry from both while it keeps a foreign hook on the post-run event.
#[test]
fn test_init_uninstall_removes_the_post_tool_use_entry_and_keeps_foreign_ones() {
    let sandbox = Sandbox::new();
    let settings_path = sandbox.claude_config().join("settings.json");

    sandbox.init().args(["--yes"]).assert().success();

    let mut json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&settings_path).unwrap()).unwrap();
    for event in ["PreToolUse", "PostToolUse"] {
        assert_eq!(
            json["hooks"][event].as_array().map(Vec::len),
            Some(1),
            "init should register one skim entry under {event}"
        );
    }
    json["hooks"]["PostToolUse"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "matcher": "Bash",
            "hooks": [{"type": "command", "command": "/usr/bin/other-hook", "timeout": 10}]
        }));
    fs::write(&settings_path, serde_json::to_string_pretty(&json).unwrap()).unwrap();

    sandbox
        .init()
        .args(["--uninstall", "--yes"])
        .assert()
        .success();

    let contents = fs::read_to_string(&settings_path).unwrap();
    assert!(
        !contents.contains("skim-rewrite"),
        "no skim entry may stay under either event"
    );
    let json: serde_json::Value = serde_json::from_str(&contents).unwrap();
    assert!(json["hooks"].get("PreToolUse").is_none());
    assert_eq!(
        json["hooks"]["PostToolUse"].as_array().map(Vec::len),
        Some(1),
        "the foreign PostToolUse hook must stay"
    );
    assert!(contents.contains("other-hook"));
}

/// Remove the `hooks.<event>` array from the `settings.json` at `path`.
fn remove_hook_event(path: &std::path::Path, event: &str) {
    let mut json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    json["hooks"].as_object_mut().unwrap().remove(event);
    fs::write(path, json.to_string()).unwrap();
}

/// An install made before the post-run hook existed has only the PreToolUse
/// entry. The next `skim init` must add the other one, not stop at "up to date".
#[test]
fn test_init_adds_the_post_tool_use_entry_to_a_pre_only_install() {
    let sandbox = Sandbox::new();
    sandbox.init().args(["--yes"]).assert().success();
    let settings_path = sandbox.claude_config().join("settings.json");
    remove_hook_event(&settings_path, "PostToolUse");

    let init = || sandbox.init().args(["--yes"]).assert().success();
    init()
        .stdout(predicate::str::contains("Claude Code: changed"))
        .stdout(predicate::str::contains(
            "settings.json (copy: settings.json.bak)",
        ));
    let json: serde_json::Value =
        serde_json::from_slice(&fs::read(&settings_path).unwrap()).unwrap();
    assert_eq!(
        json["hooks"]["PostToolUse"].as_array().map(Vec::len),
        Some(1)
    );
    assert!(is_skim_hook(&json["hooks"]["PostToolUse"][0]));
    init()
        .stdout(predicate::str::contains("Claude Code: no change"))
        .stdout(predicate::str::contains("Other PostToolUse hooks").not());
}

/// Claude Code uses one PostToolUse result per Bash call, so a foreign hook that
/// can select Bash gets a warning. One that selects another tool does not.
#[test]
fn test_init_warns_about_a_foreign_post_tool_use_hook_that_selects_bash() {
    for (matcher, warns) in [("Bash", true), ("*", true), ("Edit|Write", false)] {
        let sandbox = Sandbox::new();
        let hook = serde_json::json!({"matcher": matcher, "hooks": [
            {"type": "command", "command": "/usr/bin/other-post-hook"}
        ]});
        let settings = serde_json::json!({"hooks": {"PostToolUse": [hook]}});
        let path = sandbox.claude_config().join("settings.json");
        fs::write(path, settings.to_string()).unwrap();

        let assert = sandbox.init().args(["--yes"]).assert().success();
        let stdout = String::from_utf8_lossy(&assert.get_output().stdout).into_owned();
        assert_eq!(
            stdout.contains("other-post-hook"),
            warns,
            "matcher {matcher:?}"
        );
    }
}

/// Claude Code merges `settings.local.json` into the settings it reads, so a
/// foreign PostToolUse hook there gets the same warning, and the line names the file.
#[test]
fn test_init_warns_about_a_foreign_post_tool_use_hook_in_settings_local_json() {
    let sandbox = Sandbox::new();
    let hook = serde_json::json!({"matcher": "Bash", "hooks": [
        {"type": "command", "command": "/usr/bin/local-post-hook"}
    ]});
    let settings = serde_json::json!({"hooks": {"PostToolUse": [hook]}});
    let path = sandbox.claude_config().join("settings.local.json");
    fs::write(path, settings.to_string()).unwrap();

    let assert = sandbox.init().args(["--yes"]).assert().success();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout).into_owned();
    let line = stdout
        .lines()
        .find(|l| l.contains("Other PostToolUse hooks"))
        .unwrap_or_else(|| panic!("no warning line in:\n{stdout}"));
    assert!(line.contains("local-post-hook"), "{line}");
    assert!(line.contains("settings.local.json"), "{line}");
}

/// Other hooks' command text is filtered before it is printed: a control byte
/// or a newline in a PreToolUse or PostToolUse command must not reach the terminal.
#[test]
fn test_init_filters_other_hooks_command_text_before_printing_it() {
    let sandbox = Sandbox::new();
    let nasty = "/usr/bin/x\u{1b}[31m\nEXTRA";
    let entry = |command: &str| serde_json::json!({"matcher": "Bash", "hooks": [{"type": "command", "command": command}]});
    let settings = serde_json::json!({"hooks": {
        "PreToolUse": [entry(nasty)],
        "PostToolUse": [entry(nasty)],
    }});
    let path = sandbox.claude_config().join("settings.json");
    fs::write(path, settings.to_string()).unwrap();

    let assert = sandbox.init().args(["--yes"]).assert().success();
    let stdout = String::from_utf8_lossy(&assert.get_output().stdout).into_owned();
    assert!(stdout.contains("/usr/bin/x"), "the hook is still named");
    assert!(!stdout.contains('\u{1b}'), "control byte reached stdout");
    assert!(
        !stdout.lines().any(|l| l.starts_with("EXTRA")),
        "a newline in a command started a new line:\n{stdout}"
    );
}

/// A settings file with only the PostToolUse entry (and no script) is still an
/// install: uninstall must remove the entry, not report nothing to do.
#[test]
fn test_init_uninstall_removes_an_install_that_has_only_the_post_tool_use_entry() {
    let sandbox = Sandbox::new();
    let config = sandbox.claude_config();
    sandbox.init().args(["--yes"]).assert().success();
    remove_hook_event(&config.join("settings.json"), "PreToolUse");
    fs::remove_file(config.join("hooks/skim-rewrite.sh")).unwrap();

    sandbox
        .init()
        .args(["--uninstall", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Nothing to uninstall").not());

    let contents = fs::read_to_string(config.join("settings.json")).unwrap();
    assert!(!contents.contains("skim-rewrite"), "{contents}");
}

#[test]
fn test_init_uninstall_when_not_installed() {
    // This is a GLOBAL uninstall with no `--agent`: before sandboxing it reached
    // `uninstall_wrappers` -> real `~/.skim/bin` and `remove_guidance` -> real
    // `~/.gemini/GEMINI.md`, the exact destructive path PF-017 names. The
    // assertion itself only depends on `$CLAUDE_CONFIG_DIR` being an empty
    // existing directory, so confining it costs nothing.
    let sandbox = Sandbox::new();

    sandbox
        .init()
        .args(["--uninstall", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Nothing to uninstall"));
}

// ============================================================================
// Old search git hooks (skim 2.x)
// ============================================================================
//
// Skim 2.x wrote a marker block into `post-commit`, `post-merge` and
// `post-checkout`. `skim init` and `skim init --uninstall` take it out again and
// leave every other byte of the hook. The repository is a fake one inside the
// sandbox home: an empty `.git/hooks` directory is enough for the project-root
// walk, and nothing outside the sandbox is reachable.

/// The block that skim 2.x wrote into the search hooks, with its final newline.
const OLD_SEARCH_BLOCK: &str =
    "# skim-search-start\nskim search --update 2>/dev/null &\n# skim-search-end\n";

/// The lines of a foreign `post-commit` hook: blank lines, a tab and a comment.
const FOREIGN_POST_COMMIT: &str = "#!/bin/sh\n\n# my own hook\n\tnotify-send \"committed\"\n\n";

/// A repository in the sandbox whose search hooks are as skim 2.x left them:
/// `post-commit` holds foreign lines and the block, `post-merge` a shebang and the
/// block, `pre-push` is foreign, and `post-checkout` does not exist.
///
/// Returns the repository folder and its hooks folder.
fn repo_with_old_search_hooks(sandbox: &Sandbox) -> (std::path::PathBuf, std::path::PathBuf) {
    let project = sandbox.project_dir("repo");
    let hooks = project.join(".git").join("hooks");
    fs::create_dir_all(&hooks).unwrap();
    fs::write(
        hooks.join("post-commit"),
        format!("{FOREIGN_POST_COMMIT}{OLD_SEARCH_BLOCK}"),
    )
    .unwrap();
    fs::write(
        hooks.join("post-merge"),
        format!("#!/bin/sh\n{OLD_SEARCH_BLOCK}"),
    )
    .unwrap();
    fs::write(hooks.join("pre-push"), "#!/bin/sh\necho foreign\n").unwrap();
    (project, hooks)
}

/// The sorted names and contents of every file in `dir`, for a before/after check.
fn snapshot_files(dir: &std::path::Path) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            (
                path.file_name().unwrap().to_string_lossy().into_owned(),
                fs::read(&path).unwrap(),
            )
        })
        .collect()
}

/// `skim init` leaves only the foreign lines of a hook, byte for byte.
#[test]
fn test_init_removes_the_old_search_block_and_keeps_foreign_lines() {
    let sandbox = Sandbox::new();
    let (project, hooks) = repo_with_old_search_hooks(&sandbox);

    sandbox
        .init()
        .args([
            "--yes",
            "--agent",
            "claude-code",
            "--no-guidance",
            "--no-wrappers",
        ])
        .current_dir(&project)
        .assert()
        .success()
        .stdout(predicate::str::contains("Old search git hooks removed"));

    assert_eq!(
        fs::read_to_string(hooks.join("post-commit")).unwrap(),
        FOREIGN_POST_COMMIT,
        "only the foreign lines may remain"
    );
    assert_eq!(
        fs::read_to_string(hooks.join("post-merge")).unwrap(),
        "#!/bin/sh\n"
    );
    assert_eq!(
        fs::read_to_string(hooks.join("pre-push")).unwrap(),
        "#!/bin/sh\necho foreign\n",
        "a hook without the block is not touched"
    );
    assert!(
        !hooks.join("post-checkout").exists(),
        "init must not create a hook that was not there"
    );
}

/// An install that is already current takes the fast path and writes nothing
/// else, but the old hooks still go.
#[test]
fn test_init_removes_the_old_search_block_when_the_install_is_current() {
    let sandbox = Sandbox::new();
    sandbox
        .init()
        .args([
            "--yes",
            "--agent",
            "claude-code",
            "--no-guidance",
            "--no-wrappers",
        ])
        .assert()
        .success();
    let (project, hooks) = repo_with_old_search_hooks(&sandbox);

    sandbox
        .init()
        .args([
            "--yes",
            "--agent",
            "claude-code",
            "--no-guidance",
            "--no-wrappers",
        ])
        .current_dir(&project)
        .assert()
        .success()
        .stdout(predicate::str::contains("Claude Code: no change"))
        .stdout(predicate::str::contains("Old search git hooks removed"));

    assert_eq!(
        fs::read_to_string(hooks.join("post-commit")).unwrap(),
        FOREIGN_POST_COMMIT
    );
}

/// `skim init --dry-run` names the folder and changes no hook file.
#[test]
fn test_init_dry_run_reports_the_old_search_block_and_writes_nothing() {
    let sandbox = Sandbox::new();
    let (project, hooks) = repo_with_old_search_hooks(&sandbox);
    let before = snapshot_files(&hooks);

    sandbox
        .init()
        .args(["--yes", "--dry-run", "--agent", "claude-code"])
        .current_dir(&project)
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "[dry-run] Would remove old search git hooks",
        ));

    assert_eq!(
        snapshot_files(&hooks),
        before,
        "dry-run changed a hook file"
    );
}

/// With no supported agent installed, `skim init` stops before it touches a hook.
/// The `skim doctor` line for old search hooks says so, and this test keeps that
/// line true: the hooks stay and the exit code is not 0.
#[test]
fn test_init_with_no_agent_leaves_the_old_search_hooks_alone() {
    // `bare()` has no `.claude/`, so detection finds no agent.
    let sandbox = Sandbox::bare();
    let (project, hooks) = repo_with_old_search_hooks(&sandbox);
    let before = snapshot_files(&hooks);

    sandbox
        .init()
        .args(["--yes"])
        .current_dir(&project)
        .assert()
        .failure()
        .stderr(predicate::str::contains("No supported agents found"));

    assert_eq!(
        snapshot_files(&hooks),
        before,
        "skim init with no agent must not change a hook file"
    );
}

/// `skim init --uninstall` removes the block also when no agent hook is
/// installed: the block belongs to the repository, not to an agent.
#[test]
fn test_uninstall_removes_the_old_search_block_without_an_agent_hook() {
    let sandbox = Sandbox::new();
    let (project, hooks) = repo_with_old_search_hooks(&sandbox);

    sandbox
        .init()
        .args(["--uninstall", "--yes"])
        .current_dir(&project)
        .assert()
        .success()
        .stdout(predicate::str::contains("Old search git hooks removed"));

    assert_eq!(
        fs::read_to_string(hooks.join("post-commit")).unwrap(),
        FOREIGN_POST_COMMIT
    );
    assert_eq!(
        fs::read_to_string(hooks.join("post-merge")).unwrap(),
        "#!/bin/sh\n"
    );
}

/// `skim init --uninstall --dry-run` changes no hook file.
#[test]
fn test_uninstall_dry_run_changes_no_hook_file() {
    let sandbox = Sandbox::new();
    let (project, hooks) = repo_with_old_search_hooks(&sandbox);
    let before = snapshot_files(&hooks);

    sandbox
        .init()
        .args(["--uninstall", "--dry-run", "--yes"])
        .current_dir(&project)
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "[dry-run] Would remove old search git hooks",
        ));

    assert_eq!(
        snapshot_files(&hooks),
        before,
        "dry-run changed a hook file"
    );
}

/// Outside a git repository the cleanup does nothing and says nothing.
#[test]
fn test_init_outside_a_repository_prints_nothing_about_search_hooks() {
    let sandbox = Sandbox::new();

    sandbox
        .init()
        .args([
            "--yes",
            "--agent",
            "claude-code",
            "--no-guidance",
            "--no-wrappers",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("search git hooks").not());
}

// ============================================================================
// Hermeticity regression guard (PF-009 / PF-015)
// ============================================================================

/// Regression guard: `skim init` artifacts (hooks, wrappers, guidance) must land
/// inside the `TempDir` home owned by [`Sandbox`], not in the developer's real
/// home directory.
///
/// Covers every env-var override surface the sandbox redirects — `HOME`, the
/// five agent config dirs, the wrapper dir and the cache dir. The wrapper and
/// cache axes are asserted by walking the sandbox for anything that escaped it,
/// which is the only assertion shape that stays honest as the sandbox grows:
/// naming the artifacts one by one would pass for a var the block forgot.
#[test]
fn test_init_sandbox_artifacts_stay_inside_tempdir() {
    let sandbox = Sandbox::new();
    let claude_config = sandbox.claude_config();

    // Global install via the sandboxed helper (sets HOME + all per-agent config dirs).
    sandbox.init().args(["--yes"]).assert().success();

    // Claude Code hook artifacts must be inside the sandbox, not real ~/.claude/.
    assert!(
        claude_config.join("hooks/skim-rewrite.sh").exists(),
        "Hook script must land inside sandboxed Claude config (PF-017): \
         real ~/.claude/hooks/ must not be touched"
    );
    assert!(
        claude_config.join("settings.json").exists(),
        "settings.json must land inside sandboxed Claude config"
    );

    // Every redirected variable must resolve to a path inside the sandbox home.
    // `HOME` maps to the home itself, so `starts_with` holds for all of them.
    for (var, relative) in common::SANDBOX_REDIRECTED_VARS {
        let resolved = common::sandbox_var_path(sandbox.home(), relative);
        assert!(
            resolved.starts_with(sandbox.home()),
            "{var} must resolve inside the sandbox home, got: {}",
            resolved.display()
        );
    }

    // Wrapper dir — only created by `--wrappers`; this is a bare install.
    // If anything was written to the wrapper dir, it must be inside the sandbox.
    let sandbox_wrappers = sandbox.home().join(".skim").join("bin");
    if sandbox_wrappers.exists() {
        for entry in fs::read_dir(&sandbox_wrappers).unwrap() {
            let path = entry.unwrap().path();
            assert!(
                path.starts_with(sandbox.home()),
                "Wrapper symlink must be inside TempDir, found outside: {}",
                path.display()
            );
        }
    }

    // Uninstall via the same sandbox — cleanup must also stay inside TempDir.
    sandbox
        .init()
        .args(["--uninstall", "--yes"])
        .assert()
        .success();

    // Hook script must be gone from the sandbox (not from real ~/.claude/).
    assert!(
        !claude_config.join("hooks/skim-rewrite.sh").exists(),
        "Hook script must be removed from sandboxed Claude config after uninstall"
    );
}

// ============================================================================
// Backup
// ============================================================================

#[test]
fn test_init_creates_backup() {
    let sandbox = Sandbox::new();
    let config = sandbox.claude_config();

    // Create an existing settings.json
    fs::write(config.join("settings.json"), "{}\n").unwrap();

    sandbox.init().args(["--yes"]).assert().success();

    assert!(
        config.join("settings.json.bak").exists(),
        "Backup should be created"
    );
}

// ============================================================================
// Edge cases
// ============================================================================

#[test]
fn test_init_empty_settings_file() {
    let sandbox = Sandbox::new();
    let config = sandbox.claude_config();

    // Create a 0-byte settings.json
    fs::write(config.join("settings.json"), "").unwrap();

    sandbox.init().args(["--yes"]).assert().success();

    let contents = fs::read_to_string(config.join("settings.json")).unwrap();
    let json: serde_json::Value = serde_json::from_str(&contents).unwrap();
    assert!(
        json["hooks"]["PreToolUse"].is_array(),
        "Should create valid structure from empty file"
    );
}

#[test]
fn test_init_malformed_json() {
    let sandbox = Sandbox::new();
    let config = sandbox.claude_config();

    // Create a malformed settings.json
    fs::write(config.join("settings.json"), "{not valid json}").unwrap();

    sandbox
        .init()
        .args(["--yes"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("Failed to parse"));
}

// ============================================================================
// Hook mode tests (skim rewrite --hook)
// ============================================================================

fn hook_payload(command: &str) -> String {
    serde_json::json!({
        "hook_event_name": "PreToolUse",
        "tool_name": "Bash",
        "tool_input": {
            "command": command
        }
    })
    .to_string()
}

#[test]
fn test_hook_cargo_test_match() {
    let sandbox = Sandbox::bare();
    let output = sandbox
        .skim()
        .args(["rewrite", "--hook"])
        .write_stdin(hook_payload("cargo test"))
        .assert()
        .success();

    let stdout = String::from_utf8(output.get_output().stdout.clone()).unwrap();
    let json: serde_json::Value = serde_json::from_str(&stdout).unwrap();

    assert_eq!(json["hookSpecificOutput"]["hookEventName"], "PreToolUse");
    assert!(
        json["hookSpecificOutput"]["updatedInput"]["command"]
            .as_str()
            .unwrap()
            .contains("skim cargo test")
    );
}

#[test]
fn test_hook_no_match_empty_output() {
    let sandbox = Sandbox::bare();
    let output = sandbox
        .skim()
        .args(["rewrite", "--hook"])
        .write_stdin(hook_payload("echo hello"))
        .assert()
        .success();

    let stdout = String::from_utf8(output.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.trim().is_empty(),
        "No match should produce empty stdout"
    );
}

#[test]
fn test_hook_already_rewritten_passthrough() {
    let sandbox = Sandbox::bare();
    let output = sandbox
        .skim()
        .args(["rewrite", "--hook"])
        .write_stdin(hook_payload("skim cargo test"))
        .assert()
        .success();

    let stdout = String::from_utf8(output.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.trim().is_empty(),
        "Already-rewritten command should pass through"
    );
}

#[test]
fn test_hook_no_permission_decision() {
    let sandbox = Sandbox::bare();
    let output = sandbox
        .skim()
        .args(["rewrite", "--hook"])
        .write_stdin(hook_payload("cargo test"))
        .assert()
        .success();

    let stdout = String::from_utf8(output.get_output().stdout.clone()).unwrap();
    assert!(
        !stdout.contains("permissionDecision"),
        "SECURITY: hook must never set permissionDecision"
    );
}

#[test]
fn test_hook_malformed_json_exits_zero() {
    let sandbox = Sandbox::bare();
    let output = sandbox
        .skim()
        .args(["rewrite", "--hook"])
        .write_stdin("not json at all")
        .assert()
        .success();

    let stdout = String::from_utf8(output.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.trim().is_empty(),
        "Malformed JSON should exit 0 with empty stdout"
    );
}

#[test]
fn test_hook_missing_command_field() {
    let payload = serde_json::json!({
        "tool_name": "Bash",
        "tool_input": {
            "description": "no command field here"
        }
    })
    .to_string();

    let sandbox = Sandbox::bare();
    let output = sandbox
        .skim()
        .args(["rewrite", "--hook"])
        .write_stdin(payload)
        .assert()
        .success();

    let stdout = String::from_utf8(output.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.trim().is_empty(),
        "Missing command field should exit 0 with empty stdout"
    );
}

// ============================================================================
// Hook mode — compound commands (#45)
// ============================================================================

#[test]
fn test_hook_compound_command_rewrite() {
    // Send a compound command (&&) through hook mode — first segment should be rewritten
    let sandbox = Sandbox::bare();
    let output = sandbox
        .skim()
        .args(["rewrite", "--hook"])
        .write_stdin(hook_payload("cargo test && cargo clippy"))
        .assert()
        .success();

    let stdout = String::from_utf8(output.get_output().stdout.clone()).unwrap();
    let json: serde_json::Value = serde_json::from_str(&stdout).unwrap();

    assert_eq!(json["hookSpecificOutput"]["hookEventName"], "PreToolUse");
    let rewritten = json["hookSpecificOutput"]["updatedInput"]["command"]
        .as_str()
        .unwrap();
    assert!(
        rewritten.contains("skim cargo test"),
        "First segment should be rewritten, got: {rewritten}"
    );
    assert!(
        rewritten.contains("&&"),
        "Compound operator should be preserved, got: {rewritten}"
    );
}

#[test]
fn test_hook_pipe_command_passthrough() {
    // Pipe command where neither segment matches a rewrite rule — empty output
    let sandbox = Sandbox::bare();
    let output = sandbox
        .skim()
        .args(["rewrite", "--hook"])
        .write_stdin(hook_payload("echo hello | grep world"))
        .assert()
        .success();

    let stdout = String::from_utf8(output.get_output().stdout.clone()).unwrap();
    assert!(
        stdout.trim().is_empty(),
        "Non-matching pipe command should produce empty stdout, got: {stdout}"
    );
}

// ============================================================================
// Hook mode — version mismatch warning (#44 A2)
// ============================================================================

#[test]
fn test_hook_version_mismatch_warning() {
    // The sandbox's own SKIM_CACHE_DIR keeps the stamp file and hook.log
    // per-test; the force-raw sidecar is PPID-keyed and would otherwise bleed
    // between tests sharing a nextest runner.
    let sandbox = Sandbox::bare();
    let cache_dir = sandbox.cache_dir();

    // Set SKIM_HOOK_VERSION to a value that differs from the compiled version.
    // The warning now goes to hook.log (NEVER stderr -- GRANITE #361 Bug 3).
    let output = sandbox
        .skim()
        .args(["rewrite", "--hook"])
        .env("SKIM_HOOK_VERSION", "0.0.1")
        .write_stdin(hook_payload("cargo test"))
        .assert()
        .success();

    // CRITICAL: stderr MUST be empty in hook mode (zero-stderr invariant)
    let stderr = String::from_utf8(output.get_output().stderr.clone()).unwrap();
    assert!(
        stderr.is_empty(),
        "Hook mode must have zero stderr even on version mismatch, got: {stderr}"
    );

    // The rewrite should still succeed
    let stdout = String::from_utf8(output.get_output().stdout.clone()).unwrap();
    let json: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(
        json["hookSpecificOutput"]["updatedInput"]["command"]
            .as_str()
            .unwrap()
            .contains("skim cargo test"),
        "Rewrite should succeed despite version mismatch"
    );

    // The hook response carries no drift information: systemMessage and
    // additionalContext are absent. Drift is recorded to hook.log only;
    // skim doctor is the on-demand diagnostic.
    assert!(
        json.get("systemMessage").is_none(),
        "hook response must not contain systemMessage: {json}"
    );
    assert!(
        json["hookSpecificOutput"]
            .get("additionalContext")
            .is_none(),
        "hook response must not contain additionalContext: {json}"
    );

    // Verify warning went to hook.log file instead
    let hook_log = cache_dir.join("hook.log");
    assert!(
        hook_log.exists(),
        "Version mismatch warning should be written to hook.log"
    );
    let log_content = fs::read_to_string(&hook_log).unwrap();
    assert!(
        log_content.contains("version mismatch"),
        "hook.log should contain version mismatch warning, got: {log_content}"
    );
    // The remedy is the installed command, not a path in a build folder. The
    // unset SKIM_HOOK_BINARY also makes the unpinned line.
    assert!(
        log_content.contains("(run `skim init` to update)"),
        "the version line should name `skim init`, got: {log_content}"
    );
    assert!(
        log_content.contains("run `skim init` to upgrade the hook script"),
        "the unpinned line should name `skim init`, got: {log_content}"
    );
    assert!(
        !log_content.contains("target/release") && !log_content.contains("--yes"),
        "hook.log should not name a build path or --yes, got: {log_content}"
    );
}

/// F6: When `SKIM_HOOK_BINARY` is set to a path that differs from the running
/// binary, a daily warning must appear in hook.log — never in stderr.
#[test]
fn test_hook_binary_mismatch_warning() {
    let sandbox = Sandbox::bare();
    let cache_dir = sandbox.cache_dir();

    // Set SKIM_HOOK_BINARY to a path that does not match the running binary.
    // Use a plausible but different path: /tmp/skim-other.  The versions match
    // so only the binary path mismatch check fires (check_hook_binary_mismatch).
    let current_version = env!("CARGO_PKG_VERSION");
    let output = sandbox
        .skim()
        .args(["rewrite", "--hook"])
        .env("SKIM_HOOK_VERSION", current_version)
        .env("SKIM_HOOK_BINARY", "/tmp/skim-other-binary")
        .write_stdin(hook_payload("cargo test"))
        .assert()
        .success();

    // CRITICAL: zero-stderr invariant must hold.
    let stderr = String::from_utf8(output.get_output().stderr.clone()).unwrap();
    assert!(
        stderr.is_empty(),
        "Hook mode must have zero stderr even on binary mismatch, got: {stderr}"
    );

    // The rewrite must still succeed.
    let stdout = String::from_utf8(output.get_output().stdout.clone()).unwrap();
    let json: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(
        json["hookSpecificOutput"]["updatedInput"]["command"]
            .as_str()
            .unwrap()
            .contains("skim cargo test"),
        "Rewrite must succeed despite binary mismatch"
    );

    // The hook response carries no drift information: systemMessage and
    // additionalContext are absent. Drift is recorded to hook.log only;
    // skim doctor is the on-demand diagnostic.
    assert!(
        json.get("systemMessage").is_none(),
        "hook response must not contain systemMessage: {json}"
    );
    assert!(
        json["hookSpecificOutput"]
            .get("additionalContext")
            .is_none(),
        "hook response must not contain additionalContext: {json}"
    );

    // Warning must appear in hook.log.
    let hook_log = cache_dir.join("hook.log");
    assert!(
        hook_log.exists(),
        "Binary mismatch warning should be written to hook.log"
    );
    let log_content = fs::read_to_string(&hook_log).unwrap();
    assert!(
        log_content.contains("binary path mismatch") || log_content.contains("binary"),
        "hook.log should contain binary mismatch warning, got: {log_content}"
    );
    assert!(
        log_content.contains("(run `skim init` to update)"),
        "the binary line should name `skim init`, got: {log_content}"
    );
    assert!(
        !log_content.contains("target/release") && !log_content.contains("--yes"),
        "hook.log should not name a build path or --yes, got: {log_content}"
    );
}

// ============================================================================
// Help text
// ============================================================================

#[test]
fn test_init_help() {
    let sandbox = Sandbox::bare();
    sandbox
        .skim()
        .args(["init", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("skim init"))
        .stdout(predicate::str::contains("--global"))
        .stdout(predicate::str::contains("--project"))
        .stdout(predicate::str::contains("--yes"))
        .stdout(predicate::str::contains("--dry-run"))
        .stdout(predicate::str::contains("--uninstall"));
}

#[test]
fn test_rewrite_hook_help() {
    let sandbox = Sandbox::bare();
    sandbox
        .skim()
        .args(["rewrite", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--hook"));
}

// ============================================================================
// Guidance injection
// ============================================================================

#[test]
fn test_init_creates_guidance() {
    // Create a CLAUDE.md at the "global" location (config_dir/../CLAUDE.md won't work,
    // so we test via project mode which creates CLAUDE.md in CWD)
    let sandbox = Sandbox::new();
    let project_dir = sandbox.project_dir("proj");

    sandbox
        .init()
        .args(["--project", "--yes"])
        .current_dir(&project_dir)
        .assert()
        .success();

    // Check that CLAUDE.md was created with guidance
    let claude_md = project_dir.join("CLAUDE.md");
    assert!(
        claude_md.exists(),
        "CLAUDE.md should be created with guidance"
    );
    let content = fs::read_to_string(&claude_md).unwrap();
    assert!(
        content.contains("<!-- skim-start"),
        "CLAUDE.md should contain skim guidance section"
    );
    assert!(
        content.contains("<!-- skim-end -->"),
        "CLAUDE.md should have closing marker"
    );
    assert!(
        content.contains("skim") || content.contains("rskim"),
        "Guidance should reference skim or rskim"
    );
    for fact in [
        "below 29,000",
        "`--symbol NAME`",
        "`--max-lines N`",
        "`SKIM_PASSTHROUGH=1` for raw output",
    ] {
        assert!(
            content.contains(fact),
            "installed guidance must say {fact:?}"
        );
    }
}

#[test]
fn test_init_warns_once_and_keeps_fifo_guidance() {
    use std::os::unix::fs::{FileTypeExt, MetadataExt};

    for project in [true, false] {
        let sandbox = Sandbox::new();
        let cwd = sandbox.project_dir("proj");
        let claude_md = if project {
            cwd.join("CLAUDE.md")
        } else {
            sandbox.claude_config().join("CLAUDE.md")
        };
        let fifo_path = std::ffi::CString::new(claude_md.as_os_str().as_encoded_bytes()).unwrap();
        // SAFETY: mkfifo takes a NUL-terminated path and a mode; both are valid.
        assert_eq!(unsafe { libc::mkfifo(fifo_path.as_ptr(), 0o600) }, 0);
        let before = fs::symlink_metadata(&claude_md).unwrap();

        for _ in 0..2 {
            let mut cmd = sandbox.init();
            cmd.args(["--agent", "claude-code", "--yes", "--no-wrappers"])
                .current_dir(&cwd)
                .timeout(std::time::Duration::from_secs(15));
            if project {
                cmd.arg("--project");
            }
            let output = cmd.assert().success().get_output().clone();

            let after = fs::symlink_metadata(&claude_md).unwrap();
            assert!(after.file_type().is_fifo(), "init must keep the FIFO");
            assert_eq!(before.ino(), after.ino(), "init must not replace the FIFO");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(
                stderr
                    .matches("is not a regular file (skipping guidance)")
                    .count(),
                1,
                "init must warn once per file per run: {stderr}"
            );
        }
    }
}

#[test]
fn test_init_no_guidance_flag() {
    let sandbox = Sandbox::new();
    let project_dir = sandbox.project_dir("proj");

    sandbox
        .init()
        .args(["--project", "--yes", "--no-guidance"])
        .current_dir(&project_dir)
        .assert()
        .success();

    // CLAUDE.md should not exist (no guidance injected, file not created)
    let claude_md = project_dir.join("CLAUDE.md");
    assert!(
        !claude_md.exists(),
        "CLAUDE.md should not be created with --no-guidance"
    );
}

#[test]
fn test_init_uninstall_removes_guidance() {
    let sandbox = Sandbox::new();
    let project_dir = sandbox.project_dir("proj");

    // First install with guidance
    sandbox
        .init()
        .args(["--project", "--yes"])
        .current_dir(&project_dir)
        .assert()
        .success();

    // Verify install created guidance
    let claude_md = project_dir.join("CLAUDE.md");
    assert!(claude_md.exists(), "CLAUDE.md should exist after install");

    // Then uninstall
    sandbox
        .init()
        .args(["--project", "--uninstall", "--yes"])
        .current_dir(&project_dir)
        .assert()
        .success();

    // CLAUDE.md should not contain skim guidance (or be deleted if it was the only content)
    let claude_md = project_dir.join("CLAUDE.md");
    if claude_md.exists() {
        let content = fs::read_to_string(&claude_md).unwrap();
        assert!(
            !content.contains("skim-start"),
            "Guidance section should be removed after uninstall"
        );
    }
    // If file doesn't exist, that's also correct (was only skim content)
}

#[test]
fn test_init_guidance_idempotent() {
    let sandbox = Sandbox::new();
    let project_dir = sandbox.project_dir("proj");

    // Install twice
    for _ in 0..2 {
        sandbox
            .init()
            .args(["--project", "--yes"])
            .current_dir(&project_dir)
            .assert()
            .success();
    }

    // CLAUDE.md should have exactly one skim section
    let claude_md = project_dir.join("CLAUDE.md");
    assert!(claude_md.exists(), "CLAUDE.md should exist after init");
    let content = fs::read_to_string(&claude_md).unwrap();
    let start_count = content.matches("<!-- skim-start").count();
    assert_eq!(
        start_count, 1,
        "Should have exactly one skim section, found {}",
        start_count
    );
}

#[test]
fn test_init_dry_run_shows_guidance() {
    let sandbox = Sandbox::new();
    let project_dir = sandbox.project_dir("proj");

    sandbox
        .init()
        .args(["--project", "--yes", "--dry-run"])
        .current_dir(&project_dir)
        .assert()
        .success()
        .stdout(predicate::str::contains("guidance"));
}

const GUIDANCE_PATH_WITH_CONTROL: &str = "AGENTS\u{1b}[31m.md";
const GUIDANCE_PATH_DISPLAY: &str = "AGENTS?[31m.md";
const STALE_GUIDANCE: &str =
    "user rules\n<!-- skim-start v0.0.1 -->\nold guidance\n<!-- skim-end -->\n";

fn link_guidance(project: &std::path::Path, name: &str, text: &str) -> std::path::PathBuf {
    let file = project.join(GUIDANCE_PATH_WITH_CONTROL);
    fs::write(&file, text).unwrap();
    std::os::unix::fs::symlink(&file, project.join(name)).unwrap();
    file
}

fn assert_guidance_path_display(assert: assert_cmd::assert::Assert, expected: &str) {
    let assert = assert.success();
    let output = assert.get_output();
    let stdout = std::str::from_utf8(&output.stdout).unwrap();
    let stderr = std::str::from_utf8(&output.stderr).unwrap();
    for text in [stdout, stderr] {
        assert!(
            text.chars().all(|c| !c.is_control() || c == '\n'),
            "control character in {text:?}"
        );
    }
    assert!(
        stdout.contains(expected) || stderr.contains(expected),
        "missing {expected:?} in stdout {stdout:?} and stderr {stderr:?}"
    );
}

#[test]
fn test_project_guidance_path_display_filters_install_messages() {
    let changed = format!(
        "user rules\n<!-- skim-start v{} -->\nchanged guidance\n<!-- skim-end -->\n",
        env!("CARGO_PKG_VERSION")
    );
    for (text, dry_run, message) in [
        ("user rules\n", false, "instructions added to"),
        (STALE_GUIDANCE, false, "instructions updated in"),
        (changed.as_str(), false, "Replaced changed guidance in"),
        ("<!-- skim-start v0.0.1 -->\n", false, "skim markers in"),
        ("user rules\n", true, "Would inject guidance into"),
    ] {
        let sandbox = Sandbox::new();
        let project = sandbox.project_dir("proj");
        link_guidance(&project, "CLAUDE.md", text);
        let mut command = sandbox.init();
        command
            .current_dir(&project)
            .args(["--project", "--agent", "claude", "--yes"]);
        if dry_run {
            command.arg("--dry-run");
        }
        assert_guidance_path_display(
            command.assert(),
            &format!("{message} {GUIDANCE_PATH_DISPLAY}"),
        );
    }
}

#[test]
fn test_project_guidance_path_display_filters_skipped_file_warnings() {
    let sandbox = Sandbox::new();
    let project = sandbox.project_dir("proj");
    let file = link_guidance(&project, "CLAUDE.md", "");
    fs::write(&file, [0xff]).unwrap();

    assert_guidance_path_display(
        sandbox
            .init()
            .current_dir(&project)
            .args(["--project", "--agent", "claude", "--yes"])
            .assert(),
        "AGENTS?[31m.md is not valid UTF-8 (skipping guidance)",
    );
    assert_eq!(fs::read(file).unwrap(), [0xff]);
}

#[test]
fn test_project_guidance_path_display_filters_uninstall_and_prompt() {
    for with_hook in [false, true] {
        let sandbox = Sandbox::new();
        let project = sandbox.project_dir("proj");
        let file = link_guidance(&project, "CLAUDE.md", STALE_GUIDANCE);
        if with_hook {
            sandbox
                .init()
                .current_dir(&project)
                .args(["--project", "--agent", "claude", "--yes"])
                .assert()
                .success();
        }
        let before = fs::read(&file).unwrap();
        for (flags, message) in [
            (vec!["--dry-run", "--yes"], "[dry-run]"),
            (vec![], "Proceed?"),
            (vec!["--yes"], "Removed guidance from AGENTS?[31m.md"),
        ] {
            let mut command = sandbox.init();
            command
                .current_dir(&project)
                .args(["--uninstall", "--project", "--agent", "claude"])
                .args(&flags)
                .write_stdin("n\n");
            let assert = command.assert();
            if !with_hook && !flags.contains(&"--yes") {
                assert_guidance_path_display(assert, "Remove guidance from AGENTS?[31m.md");
            } else {
                assert_guidance_path_display(assert, message);
            }
            if !flags.contains(&"--yes") || flags.contains(&"--dry-run") {
                assert_eq!(fs::read(&file).unwrap(), before);
            }
        }
        assert_eq!(fs::read_to_string(file).unwrap(), "user rules\n");
    }
}

#[test]
fn test_project_guidance_path_display_filters_shared_file_notes() {
    let sandbox = Sandbox::new();
    let project = sandbox.project_dir("proj");
    let file = link_guidance(&project, "CLAUDE.md", STALE_GUIDANCE);
    std::os::unix::fs::symlink(&file, project.join("AGENTS.md")).unwrap();
    for agent in ["codex", "claude"] {
        sandbox
            .init()
            .current_dir(&project)
            .args(["--project", "--agent", agent, "--yes"])
            .assert()
            .success();
    }
    let before = fs::read(&file).unwrap();
    // The first uninstall has a hook. The second has only shared guidance.
    for _ in 0..2 {
        assert_guidance_path_display(
            sandbox
                .init()
                .current_dir(&project)
                .args(["--uninstall", "--project", "--agent", "claude", "--yes"])
                .assert(),
            "kept guidance in AGENTS?[31m.md; Codex CLI still uses it",
        );
        assert_eq!(fs::read(&file).unwrap(), before);
    }
}

#[test]
fn test_global_guidance_path_display_filters_target_messages() {
    let sandbox = Sandbox::bare();
    let rules = sandbox.config_dir(".kiro/steering");
    let file = link_guidance(&rules, "skim.md", STALE_GUIDANCE);
    for (flags, message) in [
        (vec!["--dry-run", "--yes"], "Would inject guidance into"),
        (vec!["--yes"], "instructions updated in"),
        (vec!["--dry-run", "--yes"], "is already current"),
        (
            vec!["--uninstall", "--dry-run"],
            "Would remove guidance from",
        ),
        (vec!["--uninstall"], "Proceed?"),
        (vec!["--uninstall", "--yes"], "Removed guidance from"),
    ] {
        let assert = sandbox.init().args(&flags).write_stdin("n\n").assert();
        assert_guidance_path_display(assert, message);
        if !flags.contains(&"--uninstall") || !flags.contains(&"--yes") {
            assert!(file.exists());
        }
    }
    assert_eq!(fs::read_to_string(file).unwrap(), "user rules\n");
}

// ============================================================================
// Cursor .mdc format
// ============================================================================

#[test]
fn test_init_cursor_creates_mdc() {
    let sandbox = Sandbox::new();
    let project_dir = sandbox.project_dir("proj");

    sandbox
        .init()
        .args(["--project", "--yes", "--agent", "cursor"])
        .current_dir(&project_dir)
        .assert()
        .success();

    // Should create .cursor/rules/skim.mdc with frontmatter
    let mdc = project_dir.join(".cursor/rules/skim.mdc");
    assert!(mdc.exists(), ".cursor/rules/skim.mdc should be created");
    let content = fs::read_to_string(&mdc).unwrap();
    assert!(content.starts_with("---\n"), "Should have YAML frontmatter");
    assert!(
        content.contains("alwaysApply: true"),
        "Should have alwaysApply"
    );
    assert!(
        content.contains("<!-- skim-start"),
        "Should have skim start marker"
    );
    assert!(
        content.contains("<!-- skim-end -->"),
        "Should have skim end marker"
    );
}

#[test]
fn test_init_cursor_uninstall_deletes_mdc() {
    let sandbox = Sandbox::new();
    let project_dir = sandbox.project_dir("proj");

    // Install
    sandbox
        .init()
        .args(["--project", "--yes", "--agent", "cursor"])
        .current_dir(&project_dir)
        .assert()
        .success();

    let mdc = project_dir.join(".cursor/rules/skim.mdc");
    assert!(mdc.exists(), "skim.mdc should exist after install");

    // Uninstall
    sandbox
        .init()
        .args(["--project", "--uninstall", "--yes", "--agent", "cursor"])
        .current_dir(&project_dir)
        .assert()
        .success();

    assert!(!mdc.exists(), "skim.mdc should be deleted on uninstall");
}

const CURSOR_GUIDANCE_WITHOUT_HOOK: &str = "---\ndescription: \"skim — context-optimized code reading for AI agents\"\nalwaysApply: true\n---\n\n<!-- skim-start v1.0.0 -->\nold guidance\n<!-- skim-end -->\n";

fn cursor_guidance_without_hook(project: &std::path::Path, text: &str) -> std::path::PathBuf {
    let file = project.join(".cursor/rules/skim.mdc");
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, text).unwrap();
    file
}

#[test]
fn test_cursor_uninstall_without_hook_deletes_owned_guidance() {
    let sandbox = Sandbox::bare();
    let project = sandbox.project_dir("proj");
    let file = cursor_guidance_without_hook(&project, CURSOR_GUIDANCE_WITHOUT_HOOK);

    sandbox
        .init()
        .current_dir(&project)
        .args(["--uninstall", "--project", "--agent", "cursor", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "Removed guidance from .cursor/rules/skim.mdc",
        ))
        .stdout(predicate::str::contains("Nothing to uninstall").not());

    assert!(
        !file.exists(),
        "guidance must go even without a project hook"
    );
}

#[test]
fn test_cursor_uninstall_without_hook_keeps_user_text() {
    let sandbox = Sandbox::bare();
    let project = sandbox.project_dir("proj");
    let text = format!("{CURSOR_GUIDANCE_WITHOUT_HOOK}\n# User rules\nKeep this text.\n");
    let file = cursor_guidance_without_hook(&project, &text);

    sandbox
        .init()
        .current_dir(&project)
        .args(["--uninstall", "--project", "--agent", "cursor", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "Removed guidance from .cursor/rules/skim.mdc",
        ));

    assert_eq!(
        fs::read_to_string(file).unwrap(),
        "---\ndescription: \"skim — context-optimized code reading for AI agents\"\nalwaysApply: true\n---\n\n# User rules\nKeep this text.\n"
    );
}

#[test]
fn test_cursor_uninstall_without_hook_or_guidance_keeps_the_noop_output() {
    let sandbox = Sandbox::bare();
    let project = sandbox.project_dir("proj");

    sandbox
        .init()
        .current_dir(&project)
        .args(["--uninstall", "--project", "--agent", "cursor", "--yes"])
        .assert()
        .success()
        .stdout("  skim hook not found. Nothing to uninstall.\n");

    assert!(!project.join(".cursor").exists());
}

#[test]
fn test_cursor_uninstall_without_hook_dry_run_keeps_guidance() {
    let sandbox = Sandbox::bare();
    let project = sandbox.project_dir("proj");
    let file = cursor_guidance_without_hook(&project, CURSOR_GUIDANCE_WITHOUT_HOOK);

    sandbox
        .init()
        .current_dir(&project)
        .args([
            "--uninstall",
            "--project",
            "--agent",
            "cursor",
            "--yes",
            "--dry-run",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "[dry-run] Would remove guidance from .cursor/rules/skim.mdc",
        ));

    assert_eq!(
        fs::read_to_string(file).unwrap(),
        CURSOR_GUIDANCE_WITHOUT_HOOK
    );
}

#[test]
fn test_cursor_uninstall_without_hook_asks_before_guidance_removal() {
    let sandbox = Sandbox::bare();
    let project = sandbox.project_dir("proj");
    let file = cursor_guidance_without_hook(&project, CURSOR_GUIDANCE_WITHOUT_HOOK);

    sandbox
        .init()
        .current_dir(&project)
        .args(["--uninstall", "--project", "--agent", "cursor"])
        .write_stdin("n\n")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "Remove guidance from .cursor/rules/skim.mdc",
        ))
        .stdout(predicate::str::contains("Cancelled."));
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        CURSOR_GUIDANCE_WITHOUT_HOOK
    );

    sandbox
        .init()
        .current_dir(&project)
        .args(["--uninstall", "--project", "--agent", "cursor"])
        .write_stdin("y\n")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "Removed guidance from .cursor/rules/skim.mdc",
        ));
    assert!(!file.exists());
}

/// A hookless uninstall must keep the exact bytes that another set-up agent uses.
#[test]
fn test_codex_uninstall_without_hook_keeps_guidance_while_crush_is_set_up() {
    let sandbox = Sandbox::bare();
    let project = sandbox.project_dir("proj");
    let file = project.join("AGENTS.md");
    fs::write(&file, "# User rules\nKeep this text.\n").unwrap();
    // Crush has no hook registration, so it counts as set up through its folder.
    fs::create_dir(project.join(".crush")).unwrap();
    sandbox
        .init()
        .current_dir(&project)
        .args(["--project", "--yes", "--agent", "crush"])
        .assert()
        .success();
    assert!(!project.join(".codex").exists());
    let before = fs::read(&file).unwrap();

    let result = sandbox
        .init()
        .current_dir(&project)
        .args(["--uninstall", "--project", "--yes", "--agent", "codex"])
        .assert()
        .success();

    assert_eq!(fs::read(&file).unwrap(), before);
    result.stdout(predicate::str::contains(
        "Note: kept guidance in AGENTS.md; Crush still uses it",
    ));
    assert!(!project.join(".codex").exists());
}

/// Global guidance removal must keep the exact user text on both sides of the block.
#[test]
fn test_global_gemini_uninstall_without_hook_removes_only_the_guidance_block() {
    let sandbox = Sandbox::bare();
    let config = sandbox.config_dir(".gemini");
    let file = config.join("GEMINI.md");
    fs::write(
        &file,
        "# User rules\nKeep this text.\n\n<!-- skim-start v0.0.1 -->\nold guidance\n<!-- skim-end -->\n\n# More user rules\nKeep these too.\n",
    )
    .unwrap();
    assert!(!config.join("settings.json").exists());
    assert!(!config.join("hooks").exists());

    let result = sandbox
        .init()
        .args(["--uninstall", "--yes", "--agent", "gemini"])
        .assert()
        .success();

    assert_eq!(
        fs::read(&file).unwrap(),
        b"# User rules\nKeep this text.\n\n# More user rules\nKeep these too.\n"
    );
    result
        .stdout(predicate::str::contains("Removed guidance from"))
        .stdout(predicate::str::contains("GEMINI.md"));
}

#[test]
fn test_init_cursor_cleans_legacy_cursorrules() {
    let sandbox = Sandbox::new();
    let project_dir = sandbox.project_dir("proj");

    // Pre-populate a .cursorrules with skim markers (legacy format)
    let cursorrules = project_dir.join(".cursorrules");
    fs::write(
        &cursorrules,
        "# User rules\n\n<!-- skim-start v1.0.0 -->\nold guidance\n<!-- skim-end -->\n\n# More user rules\n",
    )
    .unwrap();

    // Install Cursor (should create .mdc AND clean legacy .cursorrules)
    sandbox
        .init()
        .args(["--project", "--yes", "--agent", "cursor"])
        .current_dir(&project_dir)
        .assert()
        .success();

    // New .mdc should exist
    let mdc = project_dir.join(".cursor/rules/skim.mdc");
    assert!(mdc.exists(), ".cursor/rules/skim.mdc should be created");

    // Legacy .cursorrules should still exist (user may have created it)
    assert!(
        cursorrules.exists(),
        ".cursorrules should NOT be deleted (user owns it)"
    );

    // But skim markers should be removed from .cursorrules
    let content = fs::read_to_string(&cursorrules).unwrap();
    assert!(
        !content.contains("skim-start"),
        "Skim markers should be removed from .cursorrules, got: {content}"
    );
    assert!(
        content.contains("User rules"),
        "User content should be preserved in .cursorrules"
    );
}

// ============================================================================
// Phase 6: Multi-agent awareness in skim init
// ============================================================================

#[test]
fn test_init_help_mentions_agent_flag() {
    // init --help should document the --agent flag for multi-agent support
    let sandbox = Sandbox::bare();
    sandbox
        .skim()
        .args(["init", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--agent"));
}

#[test]
fn test_rewrite_help_mentions_agent_flag() {
    // rewrite --help should mention the --agent flag
    let sandbox = Sandbox::bare();
    sandbox
        .skim()
        .args(["rewrite", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--agent"));
}

// ============================================================================
// Guidance upgrade bypass tests (issue 11)
// ============================================================================

fn project_init(sandbox: &Sandbox, project: &std::path::Path, agent: &str) -> String {
    let output = sandbox
        .init()
        .args(["--project", "--agent", agent, "--yes", "--no-wrappers"])
        .current_dir(project)
        .timeout(std::time::Duration::from_secs(15))
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    String::from_utf8(output).unwrap()
}

const PROJECT_GUIDANCE: &[(&str, &str)] = &[
    ("claude-code", "CLAUDE.md"),
    ("codex", "AGENTS.md"),
    ("gemini", "GEMINI.md"),
    ("copilot", ".github/copilot-instructions.md"),
    ("cursor", ".cursor/rules/skim.mdc"),
];

#[test]
fn test_init_refreshes_each_stale_project_guidance_file_in_the_same_scope() {
    for &(agent, file) in PROJECT_GUIDANCE {
        let sandbox = Sandbox::new();
        let project = sandbox.project_dir("project");
        project_init(&sandbox, &project, agent);
        let path = project.join(file);
        let current = fs::read_to_string(&path).unwrap();
        let stale = current.replace(
            &format!("<!-- skim-start v{} -->", env!("CARGO_PKG_VERSION")),
            "<!-- skim-start v0.0.1 -->",
        );
        assert_ne!(stale, current, "{agent}");
        fs::write(&path, stale).unwrap();

        let stdout = project_init(&sandbox, &project, agent);

        assert!(
            stdout.contains("instructions updated in"),
            "{agent}: {stdout}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), current, "{agent}");
    }
}

#[test]
fn test_init_keeps_a_broken_block_warns_and_skips_the_fast_path() {
    let sandbox = Sandbox::new();
    let project = sandbox.project_dir("project");
    project_init(&sandbox, &project, "claude-code");
    let path = project.join("CLAUDE.md");
    let broken = fs::read_to_string(&path)
        .unwrap()
        .replace("<!-- skim-end -->", "user text without an end marker");
    fs::write(&path, &broken).unwrap();

    for _ in 0..2 {
        let output = sandbox
            .init()
            .args(["--project", "--agent", "claude-code", "--yes"])
            .current_dir(&project)
            .assert()
            .success()
            .get_output()
            .clone();
        let stdout = String::from_utf8(output.stdout).unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stdout.contains("Claude Code: no change"), "{stdout}");
        assert!(
            stderr.contains("warning: skim markers in CLAUDE.md"),
            "{stderr}"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), broken);
    }
}

#[test]
fn test_project_init_and_uninstall_refuse_an_outside_instruction_file_and_dry_run_names_it() {
    let sandbox = Sandbox::new();
    let project = sandbox.project_dir("project");
    project_init(&sandbox, &project, "claude-code");
    let path = project.join("CLAUDE.md");
    let outside = sandbox.home().join("outside.md");
    fs::rename(&path, &outside).unwrap();
    std::os::unix::fs::symlink(&outside, &path).unwrap();
    let before = fs::read(&outside).unwrap();

    let stdout = project_init(&sandbox, &project, "claude-code");
    assert!(
        stdout.contains("Note: CLAUDE.md leads outside this project folder"),
        "{stdout}"
    );
    assert_eq!(fs::read(&outside).unwrap(), before);
    let project_before = snapshot_tree(&project);

    sandbox
        .init()
        .args(["--project", "--agent", "claude-code", "--yes", "--dry-run"])
        .current_dir(&project)
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "Note: CLAUDE.md leads outside this project folder",
        ));
    assert_eq!(snapshot_tree(&project), project_before);
    sandbox
        .init()
        .args([
            "--uninstall",
            "--project",
            "--agent",
            "claude-code",
            "--yes",
        ])
        .current_dir(&project)
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "CLAUDE.md leads outside this project folder",
        ));
    assert_eq!(fs::read(&outside).unwrap(), before);
    assert_eq!(fs::read_link(&path).unwrap(), outside);
}

#[test]
fn test_project_init_refuses_a_cursor_folder_that_leads_outside() {
    let sandbox = Sandbox::new();
    let project = sandbox.project_dir("project");
    let outside = sandbox.project_dir("outside");
    std::os::unix::fs::symlink(&outside, project.join(".cursor")).unwrap();
    let user_file = outside.join("user.md");
    let bytes = b"user instructions\n";
    fs::write(&user_file, bytes).unwrap();
    let mode = fs::metadata(&user_file).unwrap().permissions().mode();

    sandbox
        .init()
        .args(["--project", "--agent", "cursor", "--yes", "--no-wrappers"])
        .current_dir(&project)
        .assert()
        .failure()
        .code(1)
        .stderr(predicate::str::contains(
            ".cursor leads outside this project folder",
        ));

    let entries: Vec<_> = fs::read_dir(&outside)
        .unwrap()
        .take(2)
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(entries, ["user.md"]);
    assert_eq!(fs::read(&user_file).unwrap(), bytes);
    assert_eq!(fs::metadata(&user_file).unwrap().permissions().mode(), mode);
    assert!(
        fs::symlink_metadata(project.join(".cursor"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

// Project hook scope. Keep the project and the outside fixture under one
// sandbox home. Compare the outside tree without following any links.
struct ProjectHooks {
    sandbox: Sandbox,
    project: std::path::PathBuf,
    outside: std::path::PathBuf,
}

impl ProjectHooks {
    fn new() -> Self {
        let sandbox = Sandbox::new();
        let project = sandbox.project_dir("project");
        let outside = sandbox.project_dir("outside");
        let file = outside.join("user.json");
        fs::write(&file, "{}\n").unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o640)).unwrap();
        Self {
            sandbox,
            project,
            outside,
        }
    }

    fn init(&self, args: &[&str]) -> Command {
        let mut cmd = self.sandbox.init();
        cmd.args(["--project", "--no-wrappers"])
            .args(args)
            .current_dir(&self.project)
            .timeout(std::time::Duration::from_secs(15));
        cmd
    }

    fn link(&self, name: &str, target: &std::path::Path) -> std::path::PathBuf {
        let link = self.project.join(name);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(target, &link).unwrap();
        link
    }

    fn check_outside(&self, run: impl FnOnce()) {
        let before = snapshot_tree(&self.outside);
        run();
        assert_eq!(snapshot_tree(&self.outside), before, "outside tree changed");
    }

    fn assert_prune_plan(&self, agent: &str, retired: &str) {
        self.check_outside(|| {
            self.init(&["--agent", agent, "--yes", "--no-permissions", "--dry-run"])
                .assert()
                .success()
                .stdout(predicate::str::contains(format!(
                    "Would remove entries that skim no longer seeds: {retired}"
                )));
        });
    }
}

#[derive(Debug, PartialEq, Eq)]
enum HookTreeEntry {
    Folder,
    File(Vec<u8>),
    Link(std::path::PathBuf),
}

#[derive(Debug, PartialEq, Eq)]
struct TreeSnapshot {
    mode: u32,
    entries: BTreeMap<std::path::PathBuf, (u32, HookTreeEntry)>,
}

/// Compare folder entries, modes, file bytes and link targets without following links.
fn snapshot_tree(root: &std::path::Path) -> TreeSnapshot {
    fn visit(
        root: &std::path::Path,
        path: &std::path::Path,
        depth: usize,
        entries: &mut BTreeMap<std::path::PathBuf, (u32, HookTreeEntry)>,
    ) {
        assert!(depth <= 5, "fixture tree is too deep: {path:?}");
        let meta = fs::symlink_metadata(path).unwrap();
        let entry = if meta.is_dir() {
            let mut children = fs::read_dir(path).unwrap();
            for child in children.by_ref().take(64) {
                visit(root, &child.unwrap().path(), depth + 1, entries);
            }
            assert!(children.next().is_none(), "too many entries: {path:?}");
            HookTreeEntry::Folder
        } else if meta.is_file() {
            HookTreeEntry::File(fs::read(path).unwrap())
        } else {
            assert!(meta.file_type().is_symlink(), "unexpected entry: {path:?}");
            HookTreeEntry::Link(fs::read_link(path).unwrap())
        };
        entries.insert(
            path.strip_prefix(root).unwrap().to_path_buf(),
            (meta.permissions().mode(), entry),
        );
    }

    let mut entries = BTreeMap::new();
    visit(root, root, 0, &mut entries);
    let (mode, entry) = entries.remove(std::path::Path::new("")).unwrap();
    assert_eq!(entry, HookTreeEntry::Folder);
    TreeSnapshot { mode, entries }
}

fn write_retired_seed(dir: &std::path::Path, entry: &str, config: &[u8]) {
    use sha2::{Digest, Sha256};

    let sidecar = serde_json::json!({
        "version": 1,
        "tier": "seed",
        "entries": [entry],
        "source_mirrors": {},
        "config_hash": format!("{:x}", Sha256::digest(config)),
    });
    fs::write(
        dir.join("skim-permissions.json"),
        serde_json::to_vec(&sidecar).unwrap(),
    )
    .unwrap();
}

#[test]
fn test_project_hooks_dry_run_refuses_outside_folder_without_changes() {
    let fixture = ProjectHooks::new();
    fixture.link(".cursor", &fixture.outside);
    let before = snapshot_tree(&fixture.project);

    fixture.check_outside(|| {
        fixture
            .init(&["--agent", "cursor", "--yes", "--dry-run"])
            .assert()
            .code(1)
            .stderr(predicate::str::contains(
                ".cursor leads outside this project folder",
            ));
    });
    assert_eq!(snapshot_tree(&fixture.project), before);
}

#[test]
fn test_project_hooks_uninstall_refuses_outside_folder_before_prompt() {
    let fixture = ProjectHooks::new();
    project_init(&fixture.sandbox, &fixture.project, "claude-code");
    let installed = fixture.outside.join("installed");
    fs::rename(fixture.project.join(".claude"), &installed).unwrap();
    let link = fixture.link(".claude", &installed);
    let guidance = fixture.project.join("CLAUDE.md");
    let before = fs::read_to_string(&guidance).unwrap();
    assert!(before.contains("<!-- skim-start"));

    fixture.check_outside(|| {
        fixture
            .init(&["--uninstall", "--agent", "claude-code"])
            .assert()
            .code(1)
            .stderr(predicate::str::contains(
                ".claude leads outside this project folder",
            ))
            .stdout(predicate::str::contains("    * Delete").not());
    });
    assert_eq!(fs::read_link(link).unwrap(), installed);
    assert_eq!(fs::read_to_string(guidance).unwrap(), before);
}

#[test]
fn test_project_hooks_refuse_nested_outside_hook_folders() {
    for (agent, name) in [
        ("claude-code", ".claude/hooks"),
        ("copilot", ".github/hooks"),
    ] {
        let fixture = ProjectHooks::new();
        let link = fixture.link(name, &fixture.outside);
        fixture.check_outside(|| {
            fixture
                .init(&["--agent", agent, "--yes"])
                .assert()
                .code(1)
                .stderr(predicate::str::contains(format!(
                    "{name} leads outside this project folder"
                )));
        });
        assert_eq!(fs::read_link(link).unwrap(), fixture.outside);
    }
}

#[test]
fn test_project_hooks_refuse_outside_policy_and_rule_folders_with_retired_entries() {
    for (agent, folder, file, retired, config) in [
        (
            "gemini",
            ".gemini/policies",
            "skim.toml",
            "skim rg",
            "[[rule]]\naction = \"allow\"\ntool = \"run_shell_command\"\npattern = \"skim rg\"\n",
        ),
        (
            "codex",
            ".codex/rules",
            "skim.rules",
            "rg",
            "allow(\"Bash\", \"skim rg\")\n",
        ),
    ] {
        let fixture = ProjectHooks::new();
        project_init(&fixture.sandbox, &fixture.project, agent);
        let link = fixture.link(folder, &fixture.outside);
        fs::write(fixture.outside.join(file), config).unwrap();
        write_retired_seed(link.parent().unwrap(), retired, config.as_bytes());
        let project_before = snapshot_tree(&fixture.project);

        for operation in [None, Some("--uninstall")] {
            fixture.check_outside(|| {
                fixture
                    .init(&["--agent", agent, "--yes"])
                    .args(operation)
                    .assert()
                    .code(1)
                    .stderr(predicate::str::contains(format!(
                        "{folder} leads outside this project folder"
                    )));
            });
            assert_eq!(snapshot_tree(&fixture.project), project_before);
        }

        // A local copy must report a prune with the same sidecar and bytes.
        fs::remove_file(&link).unwrap();
        fs::create_dir(&link).unwrap();
        fs::write(link.join(file), config).unwrap();
        if agent == "gemini" {
            fixture
                .init(&["--agent", agent, "--dry-run"])
                .assert()
                .success()
                .stdout(predicate::str::contains("Would remove the old policy file"));
        } else {
            fixture.assert_prune_plan(agent, retired);
        }
    }
}

#[test]
fn test_project_hooks_replace_owned_final_links() {
    let fixture = ProjectHooks::new();
    let target = fixture.outside.join("user.json");
    let paths = ["skim-rewrite.sh", "skim-copilot.sha256", "skim.json"]
        .map(|name| fixture.link(&format!(".github/hooks/{name}"), &target));

    fixture.check_outside(|| {
        fixture
            .init(&["--agent", "copilot", "--yes", "--force"])
            .assert()
            .success();
    });
    for (path, mode) in paths.iter().zip([0o755, 0o600, 0o600]) {
        let meta = fs::symlink_metadata(path).unwrap();
        assert!(meta.is_file(), "expected a regular file: {path:?}");
        assert_eq!(meta.permissions().mode() & 0o777, mode, "{path:?}");
    }
}

#[test]
fn test_project_hooks_leave_dangling_temp_target_and_manifest_target_absent() {
    let fixture = ProjectHooks::new();
    let temp_target = fixture.outside.join("absent-temp");
    let temp = fixture.link(".claude/hooks/skim-rewrite.sh.tmp", &temp_target);
    let manifest = fixture.link(
        ".claude/hooks/skim-claude-code.sha256",
        &fixture.outside.join("absent-manifest"),
    );

    fixture.check_outside(|| {
        fixture
            .init(&["--agent", "claude-code", "--yes"])
            .assert()
            .success();
    });
    assert_eq!(fs::read_link(temp).unwrap(), temp_target);
    assert!(fs::symlink_metadata(manifest).unwrap().is_file());
}

#[test]
fn test_project_hooks_refuse_outside_config_links_present_or_dangling() {
    for (file, reason) in [
        ("user.json", "leads outside this project folder"),
        (
            "absent.json",
            "is a link that does not end at a regular file",
        ),
    ] {
        let fixture = ProjectHooks::new();
        fixture.link(".claude/settings.json", &fixture.outside.join(file));
        let before = snapshot_tree(&fixture.project);

        fixture.check_outside(|| {
            fixture
                .init(&["--agent", "claude-code", "--yes"])
                .assert()
                .code(1)
                .stderr(predicate::str::contains(format!(
                    ".claude/settings.json {reason}"
                )));
        });
        assert_eq!(snapshot_tree(&fixture.project), before);
    }
}

#[test]
fn test_project_hooks_keep_outside_link_in_config_chain_on_install_and_uninstall() {
    let fixture = ProjectHooks::new();
    project_init(&fixture.sandbox, &fixture.project, "cursor");
    let name = ".cursor/hooks.json";
    let real = fixture.project.join("hook-config.json");
    fs::rename(fixture.project.join(name), &real).unwrap();
    let intermediate = fixture.outside.join("link.json");
    std::os::unix::fs::symlink(real, &intermediate).unwrap();
    fixture.link(name, &intermediate);
    let before = snapshot_tree(&fixture.project);

    for operation in [None, Some("--uninstall")] {
        fixture.check_outside(|| {
            fixture
                .init(&["--agent", "cursor", "--yes"])
                .args(operation)
                .assert()
                .code(1)
                .stderr(predicate::str::contains(
                    ".cursor/hooks.json is a link that does not end at a regular file",
                ));
        });
        assert_eq!(snapshot_tree(&fixture.project), before);
    }
}

#[test]
fn test_project_hooks_refuse_config_chains_before_claude_or_copilot_prune() {
    const RETIRED: &str = "Bash(skim rg:*)";
    for (agent, name, config) in [
        (
            "claude-code",
            ".claude/settings.json",
            serde_json::json!({"permissions": {"allow": [RETIRED]}}),
        ),
        (
            "copilot",
            ".github/permissions-config.json",
            serde_json::json!({"/old-project": {"allow": [RETIRED]}}),
        ),
    ] {
        let fixture = ProjectHooks::new();
        let bytes = serde_json::to_vec(&config).unwrap();
        let real = fixture.project.join("permissions.json");
        fs::write(&real, &bytes).unwrap();
        let intermediate = fixture.outside.join("permissions-link.json");
        std::os::unix::fs::symlink(&real, &intermediate).unwrap();
        let link = fixture.link(name, &intermediate);
        write_retired_seed(link.parent().unwrap(), RETIRED, &bytes);
        let before = snapshot_tree(&fixture.project);

        fixture.check_outside(|| {
            fixture
                .init(&["--agent", agent, "--yes", "--no-permissions"])
                .assert()
                .code(1)
                .stderr(predicate::str::contains(format!(
                    "{name} is a link that does not end at a regular file"
                )));
        });
        assert_eq!(snapshot_tree(&fixture.project), before);

        // Prove the same bytes and sidecar qualify without the link chain.
        fs::remove_file(&link).unwrap();
        fs::write(link, bytes).unwrap();
        fixture.assert_prune_plan(agent, RETIRED);
    }
}

#[test]
fn test_project_hooks_install_and_uninstall_through_inside_folder_link() {
    let fixture = ProjectHooks::new();
    let real = fixture.project.join("inside");
    fs::create_dir(&real).unwrap();
    let link = fixture.link(".claude", &real);
    let script = real.join("hooks/skim-rewrite.sh");
    let manifest = real.join("hooks/skim-claude-code.sha256");
    let settings = real.join("settings.json");

    fixture.check_outside(|| {
        fixture
            .init(&["--agent", "claude-code", "--yes"])
            .assert()
            .success();
        assert!(script.is_file());
        assert!(manifest.is_file());
        assert!(
            fs::read_to_string(&settings)
                .unwrap()
                .contains("skim-rewrite.sh")
        );
    });
    fixture.check_outside(|| {
        fixture
            .init(&["--uninstall", "--agent", "claude-code", "--yes"])
            .assert()
            .success();
        assert!(!script.exists());
        assert!(!manifest.exists());
        assert!(
            !fs::read_to_string(settings)
                .unwrap()
                .contains("skim-rewrite.sh")
        );
    });
    assert_eq!(fs::read_link(link).unwrap(), real);
}

#[test]
fn test_project_hooks_patch_inside_config_link_and_keep_it() {
    let fixture = ProjectHooks::new();
    let real = fixture.project.join("user-settings.json");
    fs::write(&real, r#"{"user_key":"keep"}"#).unwrap();
    let link = fixture.link(".claude/settings.json", &real);

    for operation in [None, Some("--uninstall")] {
        fixture.check_outside(|| {
            fixture
                .init(&["--agent", "claude-code", "--yes"])
                .args(operation)
                .assert()
                .success();
        });
        let contents = fs::read_to_string(&real).unwrap();
        let settings: serde_json::Value = serde_json::from_str(&contents).unwrap();
        assert_eq!(settings["user_key"], "keep");
        assert_eq!(contents.contains("skim-rewrite.sh"), operation.is_none());
        assert_eq!(fs::read_link(&link).unwrap(), real);
    }
}

#[test]
fn test_project_hooks_refuse_dangling_agent_folders_inside_or_outside() {
    for inside in [false, true] {
        let fixture = ProjectHooks::new();
        let parent = if inside {
            &fixture.project
        } else {
            &fixture.outside
        };
        fixture.link(".cursor", &parent.join("absent"));
        let before = snapshot_tree(&fixture.project);

        fixture.check_outside(|| {
            fixture
                .init(&["--agent", "cursor", "--yes"])
                .assert()
                .code(1)
                .stderr(predicate::str::contains("skim could not check .cursor"));
        });
        assert_eq!(snapshot_tree(&fixture.project), before);
    }
}

#[test]
fn test_project_hooks_auto_detect_installs_other_agents_after_a_refusal() {
    let fixture = ProjectHooks::new();
    fixture.sandbox.config_dir(".cursor");
    let link = fixture.link(".cursor", &fixture.outside);

    fixture.check_outside(|| {
        fixture
            .init(&["--yes"])
            .assert()
            .code(1)
            .stderr(predicate::str::contains(
                "✗ Cursor: failed — .cursor leads outside this project folder",
            ));
    });
    assert!(
        fixture
            .project
            .join(".claude/hooks/skim-rewrite.sh")
            .is_file()
    );
    assert_eq!(fs::read_link(link).unwrap(), fixture.outside);
}

#[test]
fn test_project_claude_link_uses_the_shared_agents_file_and_stays_current_in_both_gates() {
    let sandbox = Sandbox::new();
    let project = sandbox.project_dir("project");
    let agents = project.join("AGENTS.md");
    fs::write(&agents, "user instructions\n").unwrap();
    std::os::unix::fs::symlink("AGENTS.md", project.join("CLAUDE.md")).unwrap();
    project_init(&sandbox, &project, "claude-code");
    project_init(&sandbox, &project, "codex");
    let current = fs::read_to_string(&agents).unwrap();
    assert!(current.starts_with("user instructions\n"));
    assert_eq!(current.matches("<!-- skim-start").count(), 1);
    assert!(!current.contains("## Command wrapping"));
    let before = snapshot_tree(&project);

    for agent in ["claude-code", "codex"] {
        let stdout = project_init(&sandbox, &project, agent);
        assert!(stdout.contains(": no change"), "{agent}: {stdout}");
        sandbox
            .init()
            .args(["--project", "--agent", agent, "--yes", "--dry-run"])
            .current_dir(&project)
            .assert()
            .success()
            .stdout(predicate::str::contains("[dry-run] No change"));
        assert_eq!(snapshot_tree(&project), before, "{agent}");
    }
    assert_eq!(
        fs::read_link(project.join("CLAUDE.md")).unwrap(),
        std::path::Path::new("AGENTS.md")
    );
}

#[test]
fn test_project_cursor_keeps_an_outside_legacy_file_and_prints_its_refusal() {
    let sandbox = Sandbox::new();
    let project = sandbox.project_dir("project");
    let outside = sandbox.home().join("outside.md");
    let text = "user text\n<!-- skim-start v0.0.1 -->\nold block\n<!-- skim-end -->\n";
    fs::write(&outside, text).unwrap();
    std::os::unix::fs::symlink(&outside, project.join(".cursorrules")).unwrap();

    let stdout = project_init(&sandbox, &project, "cursor");

    assert!(
        stdout.contains("Note: .cursorrules leads outside this project folder"),
        "{stdout}"
    );
    assert_eq!(fs::read_to_string(&outside).unwrap(), text);
    sandbox
        .init()
        .args(["--uninstall", "--project", "--agent", "cursor", "--yes"])
        .current_dir(&project)
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "Note: .cursorrules leads outside this project folder",
        ));
    assert_eq!(fs::read_to_string(&outside).unwrap(), text);
    assert_eq!(
        fs::read_link(project.join(".cursorrules")).unwrap(),
        outside
    );
}

#[test]
fn test_init_guidance_upgrade_updates_stale_version() {
    // Verifies that is_guidance_current returns false when the guidance section
    // contains a stale version marker, causing a re-run of init --yes to
    // update guidance rather than print "Claude Code: no change".
    let sandbox = Sandbox::new();
    let project_dir = sandbox.project_dir("proj");

    // Step 1: fresh install — creates guidance at the current version
    sandbox
        .init()
        .args(["--project", "--yes"])
        .current_dir(&project_dir)
        .assert()
        .success();

    let claude_md = project_dir.join("CLAUDE.md");
    assert!(
        claude_md.exists(),
        "CLAUDE.md should exist after initial install"
    );

    // Step 2: manually overwrite the guidance section with an old version marker
    let content = fs::read_to_string(&claude_md).unwrap();
    assert!(
        content.contains("<!-- skim-start"),
        "Initial install should have created a skim-start marker"
    );
    // Replace the versioned marker with an obviously stale one
    let stale_content = {
        let start = content
            .find("<!-- skim-start")
            .expect("start marker must exist");
        let marker_end = content[start..]
            .find(" -->")
            .expect("marker closing must exist");
        let mut s = content.clone();
        s.replace_range(start..start + marker_end + 4, "<!-- skim-start v0.0.1 -->");
        s
    };
    fs::write(&claude_md, &stale_content).unwrap();
    assert!(
        stale_content.contains("<!-- skim-start v0.0.1 -->"),
        "Stale marker should be present after manual overwrite"
    );

    // Step 3: re-run init --yes — should NOT say "Claude Code: no change"
    let output = sandbox
        .init()
        .args(["--project", "--yes"])
        .current_dir(&project_dir)
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    let stdout = String::from_utf8_lossy(&output);

    assert!(
        !stdout.contains("Claude Code: no change"),
        "Should not say 'Claude Code: no change' when guidance version is stale; got:\n{stdout}"
    );

    // Step 4: verify the guidance was updated to the current version
    let updated = fs::read_to_string(&claude_md).unwrap();
    assert!(
        !updated.contains("v0.0.1"),
        "Stale version marker should have been replaced"
    );
    assert!(
        updated.contains("<!-- skim-start v"),
        "Updated file should have a versioned skim-start marker"
    );
    // The new marker should not be the old stale version
    let current_version = env!("CARGO_PKG_VERSION");
    assert!(
        updated.contains(&format!("<!-- skim-start v{current_version} -->")),
        "Updated marker should reference the current binary version ({current_version})"
    );
}

#[test]
fn test_init_no_marketplace_in_settings() {
    let sandbox = Sandbox::new();
    let config = sandbox.claude_config();

    sandbox.init().args(["--yes"]).assert().success();

    let settings = fs::read_to_string(config.join("settings.json")).unwrap();
    assert!(
        !settings.contains("marketplace"),
        "SECURITY: settings must never contain marketplace field"
    );
}

// ============================================================================
// Multi-agent auto-detect install and uninstall loop (issues 3 & 4)
// ============================================================================

#[test]
fn test_init_multi_agent_auto_detect_installs_claude_and_gemini() {
    // The sandbox sets an override for every agent, and detect_installed_agents
    // in override mode only picks up agents whose override path EXISTS. Creating
    // just .claude/ and .gemini/ therefore scopes detection to those two.
    let sandbox = Sandbox::new();
    sandbox.config_dir(".gemini");
    // Project dir: `skim init --project` installs to CWD-relative dirs, so both
    // agents write to <project>/.claude/ and <project>/.gemini/ respectively —
    // no home-directory writes occur during the test.
    let project_dir = sandbox.project_dir("proj");

    sandbox
        .skim()
        .args(["init", "--project", "--yes", "--no-guidance"])
        .current_dir(&project_dir)
        .assert()
        .success();

    // Claude Code: settings.json with hook entry
    let claude_settings = project_dir.join(".claude/settings.json");
    assert!(
        claude_settings.exists(),
        "Claude Code settings.json should be created by auto-detect install"
    );
    let claude_json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&claude_settings).unwrap()).unwrap();
    let ptu = claude_json["hooks"]["PreToolUse"].as_array().unwrap();
    assert!(
        ptu.iter().any(is_skim_hook),
        "Claude Code settings.json should contain a skim PreToolUse hook"
    );

    // Gemini CLI: settings.json with hook entry under .gemini/ using BeforeTool event key
    let gemini_settings = project_dir.join(".gemini/settings.json");
    assert!(
        gemini_settings.exists(),
        "Gemini CLI settings.json should be created by auto-detect install"
    );
    let gemini_json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&gemini_settings).unwrap()).unwrap();
    // Gemini CLI uses BeforeTool (not PreToolUse) as its hook event key
    let gbefore = gemini_json["hooks"]["BeforeTool"].as_array().unwrap();
    assert!(
        gbefore.iter().any(is_skim_hook),
        "Gemini CLI settings.json should contain a skim BeforeTool hook"
    );

    // Hook scripts must be created for both agents
    assert!(
        project_dir.join(".claude/hooks/skim-rewrite.sh").exists(),
        "Claude Code hook script should be created"
    );
    assert!(
        project_dir.join(".gemini/hooks/skim-rewrite.sh").exists(),
        "Gemini CLI hook script should be created"
    );
}

#[test]
fn test_init_multi_agent_auto_detect_uninstalls_claude_and_gemini() {
    // Scope auto-detect to Claude Code and Gemini CLI by creating only those
    // two override directories inside the sandbox.
    let sandbox = Sandbox::new();
    sandbox.config_dir(".gemini");
    let project_dir = sandbox.project_dir("proj");

    // Step 1: install both agents
    sandbox
        .skim()
        .args(["init", "--project", "--yes", "--no-guidance"])
        .current_dir(&project_dir)
        .assert()
        .success();

    // Verify hook scripts exist after install
    let claude_hook = project_dir.join(".claude/hooks/skim-rewrite.sh");
    let gemini_hook = project_dir.join(".gemini/hooks/skim-rewrite.sh");
    assert!(
        claude_hook.exists(),
        "Claude Code hook should exist after install"
    );
    assert!(
        gemini_hook.exists(),
        "Gemini CLI hook should exist after install"
    );

    // Step 2: uninstall both agents without specifying --agent
    sandbox
        .skim()
        .args(["init", "--project", "--uninstall", "--yes", "--force"])
        .current_dir(&project_dir)
        .assert()
        .success();

    // Hook scripts should be gone
    assert!(
        !claude_hook.exists(),
        "Claude Code hook script should be deleted after uninstall"
    );
    assert!(
        !gemini_hook.exists(),
        "Gemini CLI hook script should be deleted after uninstall"
    );

    // Settings files should have skim hook entries removed.
    // Both files must still exist (uninstall patches them, not deletes them).
    let claude_settings = project_dir.join(".claude/settings.json");
    assert!(
        claude_settings.exists(),
        "Claude Code settings.json must still exist after uninstall (hook entries are removed, file is kept)"
    );
    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&claude_settings).unwrap()).unwrap();
    let hooks = json.get("hooks");
    assert!(
        hooks.is_none() || hooks.and_then(|h| h.get("PreToolUse")).is_none(),
        "Claude Code hooks.PreToolUse should be removed after uninstall"
    );

    let gemini_settings = project_dir.join(".gemini/settings.json");
    assert!(
        gemini_settings.exists(),
        "Gemini CLI settings.json must still exist after uninstall (hook entries are removed, file is kept)"
    );
    let json: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&gemini_settings).unwrap()).unwrap();
    let hooks = json.get("hooks");
    // Gemini CLI uses BeforeTool as its hook event key
    assert!(
        hooks.is_none() || hooks.and_then(|h| h.get("BeforeTool")).is_none(),
        "Gemini CLI hooks.BeforeTool should be removed after uninstall"
    );
}

// ============================================================================
// Fix 3: Gemini dry-run uses BeforeTool hook key (not hardcoded PreToolUse)
// ============================================================================

/// `skim init --agent gemini --no-guidance --dry-run` must show "BeforeTool"
/// in the patch-settings description line, not the hardcoded "PreToolUse".
#[test]
fn test_gemini_dry_run_shows_before_tool_hook_key() {
    let sandbox = Sandbox::bare();
    sandbox.config_dir(".gemini");

    let output = sandbox
        .skim()
        .args(["init", "--agent", "gemini", "--no-guidance", "--dry-run"])
        .output()
        .expect("skim init must run");

    assert!(
        output.status.success(),
        "skim init --agent gemini --dry-run must exit 0; stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);

    // Gemini uses BeforeTool — must appear in the hook-key description
    assert!(
        stdout.contains("BeforeTool"),
        "Gemini dry-run output must mention 'BeforeTool'; got:\n{stdout}"
    );

    // The patch-description line must use BeforeTool, not PreToolUse.
    // Scope assertion to the Would-patch / Patch-settings line to avoid false
    // positives from other output sections that could mention PreToolUse.
    let patch_line = stdout
        .lines()
        .find(|l| l.contains("Would patch") || l.contains("Patch settings"));
    let line = patch_line.expect(
        "dry-run must emit a 'Would patch' or 'Patch settings' summary line; got nothing in stdout",
    );
    assert!(
        !line.contains("PreToolUse"),
        "Gemini dry-run patch line must use 'BeforeTool', not 'PreToolUse'; line: {line}"
    );
}

// ============================================================================
// B5c-CLI: commit drift triggers rewrite
// ============================================================================

/// B5c-CLI: `skim init --yes` must rewrite the hook script when the installed
/// script records a stale git commit but the version is current.
///
/// This drives the actual `skim init` binary to cover the full detection path:
/// `detect_state` reads the script, `hook_is_current()` returns false (stale
/// commit), the fast path is skipped, and `create_hook_script` rewrites the
/// script with the current commit.
#[test]
fn test_init_rewrites_hook_on_stale_commit_same_version() {
    let compiled_commit = option_env!("SKIM_GIT_COMMIT").unwrap_or("unknown");
    if compiled_commit == "unknown" {
        // Tarball / crates.io build: commit check is skipped; test is not applicable.
        return;
    }

    let sandbox = Sandbox::new();
    let config = sandbox.claude_config();

    // Step 1: Install once to get a valid hook structure (settings.json + script).
    sandbox.init().args(["--yes"]).assert().success();

    // Step 2: Overwrite the hook script with the correct version but a STALE commit.
    let hook_path = config.join("hooks/skim-rewrite.sh");
    let current_version = env!("CARGO_PKG_VERSION");
    let stale_commit = "000000000000stale";
    assert_ne!(
        stale_commit, compiled_commit,
        "sanity: stale placeholder must differ from the actual compiled commit"
    );
    let stale_script = format!(
        "#!/usr/bin/env bash\n\
         # skim-hook v{version}\n\
         # Generated by: skim init -- do not edit manually\n\
         export SKIM_HOOK_VERSION=\"{version}\"\n\
         export SKIM_HOOK_BINARY='/usr/local/bin/skim'\n\
         export SKIM_HOOK_COMMIT={stale}\n\
         if [ -x \"$SKIM_HOOK_BINARY\" ]; then exec \"$SKIM_HOOK_BINARY\" rewrite --hook --agent claude-code; fi\n\
         exec skim rewrite --hook --agent claude-code\n",
        version = current_version,
        stale = stale_commit,
    );
    fs::write(&hook_path, &stale_script).unwrap();

    // Step 3: Re-run `skim init --yes` — must detect the commit drift and rewrite.
    sandbox
        .init()
        .args(["--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains(concat!(
            "hook updated (new build of ",
            env!("CARGO_PKG_VERSION"),
            ")"
        )))
        .stdout(predicate::str::contains("Claude Code: no change").not());

    // Step 4: The rewritten script must now record the current (non-stale) commit.
    let updated_content = fs::read_to_string(&hook_path).unwrap();
    assert!(
        updated_content.contains(&format!("export SKIM_HOOK_COMMIT={compiled_commit}")),
        "Rewritten script must pin the current commit ({compiled_commit}), got:\n{updated_content}"
    );
    assert!(
        !updated_content.contains(stale_commit),
        "Rewritten script must NOT retain the stale commit ({stale_commit}), got:\n{updated_content}"
    );
}

/// After a commit-correct install, re-running `skim init --yes` must skip
/// (no rewrite) when version AND commit are both current.
///
/// Guards against the fix over-correcting: init must not rewrite on every invocation.
#[test]
fn test_init_skips_when_version_and_commit_are_current() {
    let sandbox = Sandbox::new();

    // First install — establishes a fully-pinned script.
    sandbox.init().args(["--yes"]).assert().success();

    // Second install with the identical binary — must be idempotent.
    sandbox
        .init()
        .args(["--yes"])
        .assert()
        .success()
        // Must NOT rewrite the script.
        .stdout(predicate::str::contains("Claude Code: no change"))
        .stdout(predicate::str::contains("hook updated").not());
}

// ============================================================================
// Fix 1: `init --wrappers` on a current install runs wrappers (C-3)
// ============================================================================

/// `skim init --wrappers` on a fully-current hook install must install wrappers
/// even though the fast path fires (C-3 fix: `maybe_install_wrappers` now runs
/// inside the fast path before `print_already_up_to_date`).
///
/// Previously `--wrappers` bypassed the fast path entirely; after C-3 the fast
/// path IS hit and "Claude Code: no change" IS printed, but wrappers ARE still
/// installed because they run first inside the fast-path block.
#[test]
fn test_init_wrappers_bypasses_fast_path() {
    let sandbox = Sandbox::new();

    // Step 1: Fresh install without wrappers — hook becomes current.
    sandbox.init().args(["--yes"]).assert().success();

    // Step 2: Re-run with --wrappers — fast path fires AND wrappers are installed.
    let out = sandbox
        .init()
        .args(["--yes", "--wrappers"])
        .output()
        .unwrap();

    assert!(out.status.success(), "init --wrappers must succeed");
    let stdout = String::from_utf8_lossy(&out.stdout);
    // After C-3: fast path fires (wrappers run inside it), so "Claude Code: no change"
    // IS printed at the end.
    assert!(
        stdout.contains("Claude Code: no change"),
        "init --wrappers on a current install must print the fast-path message after installing wrappers, got:\n{stdout}"
    );
    // The wrappers line must appear (created or already-correct).
    assert!(
        stdout.contains("Wrappers:"),
        "init --wrappers on a current install must run wrapper installation, got:\n{stdout}"
    );
}

// ============================================================================
// Fix 2: `init --force` bypasses fast path (A-1)
// ============================================================================

/// `skim init --force` on a fully-current install must NOT exit via the fast
/// path — it must run the full install path even when everything is up to date.
///
/// Before A-1, `flags.force` was never read in `install.rs` so `--force` was
/// silently a no-op (empirically confirmed; see empirical-doctor-init-verification.md).
#[test]
fn test_init_force_bypasses_fast_path() {
    let sandbox = Sandbox::new();

    let init = || sandbox.init();
    init()
        .args(["--agent", "claude-code", "--no-guidance"])
        .assert()
        .success();
    let path = sandbox
        .claude_config()
        .join("hooks/skim-claude-code.sha256");
    let original = fs::read_to_string(&path).unwrap();
    let with_note = format!("{original}# test note\n");
    fs::write(&path, &with_note).unwrap();

    init()
        .args(["--agent", "claude-code", "--no-guidance"])
        .assert()
        .success();
    assert_eq!(fs::read_to_string(&path).unwrap(), with_note);

    init()
        .args(["--agent", "claude-code", "--no-guidance", "--force"])
        .assert()
        .success();
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
}

/// `skim init --force` on an install whose hook lacks `SKIM_HOOK_BINARY` (absent
/// pin, repairable) must rewrite the hook script and add the pin.
///
/// This exercises the repair path: even though the hook's format is stale
/// (`hook_is_current() == false`), `--force` ensures we always run through the
/// full install path.  Without `--force`, the same result is reached via the
/// slow path (hook is already detected as stale), so the test mainly demonstrates
/// that `--force` does not interfere with the repair.
#[test]
fn test_init_force_repairs_unpinned_hook() {
    let sandbox = Sandbox::new();
    let config = sandbox.claude_config();

    // Step 1: Write a pre-pin hook script directly (simulates a legacy install
    // without SKIM_HOOK_BINARY).
    let hooks_dir = config.join("hooks");
    fs::create_dir_all(&hooks_dir).unwrap();
    let hook_path = hooks_dir.join("skim-rewrite.sh");
    let version = env!("CARGO_PKG_VERSION");
    let unpinned_script = format!(
        "#!/usr/bin/env bash\n\
         # skim-hook v{version}\n\
         export SKIM_HOOK_VERSION=\"{version}\"\n\
         exec skim rewrite --hook --agent claude-code\n"
    );
    fs::write(&hook_path, &unpinned_script).unwrap();
    #[cfg(unix)]
    {
        let mut perms = fs::metadata(&hook_path).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&hook_path, perms).unwrap();
    }

    // Also create a minimal settings.json so init can find the hook entry.
    let settings_path = config.join("settings.json");
    fs::write(
        &settings_path,
        r#"{"hooks":{"PreToolUse":[{"matcher":"","hooks":[{"type":"command","command":"skim-rewrite.sh rewrite --hook --agent claude-code"}]}]}}"#,
    )
    .unwrap();

    // Step 2: Run init with --force — must detect the missing pin and rewrite.
    sandbox
        .init()
        .args([
            "--yes",
            "--agent",
            "claude-code",
            "--no-guidance",
            "--no-wrappers",
            "--force",
        ])
        .assert()
        .success();

    // Step 3: Rewritten script must export SKIM_HOOK_BINARY.
    let updated = fs::read_to_string(&hook_path).unwrap();
    assert!(
        updated.contains("export SKIM_HOOK_BINARY="),
        "repaired script must export SKIM_HOOK_BINARY, got:\n{updated}"
    );
    // And must NOT use the old _SKIM_BIN local variable (D5 cleanup).
    assert!(
        !updated.contains("_SKIM_BIN="),
        "repaired script must not set _SKIM_BIN (D5 removed it), got:\n{updated}"
    );
}

// ============================================================================
// Fix 3: repeat `init --wrappers` does not clobber settings.json.bak (C-3)
// ============================================================================

/// Running `skim init --wrappers` twice on a current install must NOT clobber
/// `settings.json.bak`.  Before C-3, `--wrappers` bypassed the fast path and
/// re-ran `execute_install`, which re-invoked `patch_settings` which created a
/// new `.bak` that overwrote the user's original backup.
#[test]
fn test_init_repeat_wrappers_does_not_clobber_bak() {
    let sandbox = Sandbox::new();
    let config = sandbox.claude_config();

    // Write a sentinel settings.json so patch_settings has something to back up.
    let settings_path = config.join("settings.json");
    let original_content = r#"{"custom":"user setting"}"#;
    fs::write(&settings_path, original_content).unwrap();

    let bak_path = config.join("settings.json.bak");

    // Step 1: First install with --wrappers — creates bak from the original file.
    sandbox
        .init()
        .args([
            "--yes",
            "--agent",
            "claude-code",
            "--no-guidance",
            "--wrappers",
        ])
        .assert()
        .success();

    // The bak must exist and preserve the original content.
    assert!(
        bak_path.exists(),
        "settings.json.bak must be created on first install"
    );
    let bak_after_first = fs::read_to_string(&bak_path).unwrap();
    assert!(
        bak_after_first.contains("user setting"),
        "bak must preserve original content, got:\n{bak_after_first}"
    );

    // Step 2: Second install with --wrappers on a now-current hook.
    // After C-3: fast path fires (wrappers run inside it, hook is NOT reinstalled),
    // so settings.json is NOT re-read and bak is NOT overwritten.
    sandbox
        .init()
        .args([
            "--yes",
            "--agent",
            "claude-code",
            "--no-guidance",
            "--wrappers",
        ])
        .assert()
        .success();

    // The bak must still contain the original content — NOT the post-install
    // settings.json (which has the skim hook entry added).
    let bak_after_second = fs::read_to_string(&bak_path).unwrap();
    assert_eq!(
        bak_after_first, bak_after_second,
        "settings.json.bak must not be clobbered by a second --wrappers run"
    );
}

// ============================================================================
// Fix: integrity-aware self-heal — tampered hooks are REPAIRED, not laundered
// ============================================================================

/// After tampering with a hook script (appending one byte) that still passes
/// `hook_is_current()` (version/commit markers unchanged), `skim init` must
/// REPAIR the script by regenerating from source — NOT launder the tampered
/// bytes into the manifest.
///
/// Before this fix, the self-heal path inside `create_hook_script` would
/// re-hash the on-disk tampered bytes and write them into the manifest
/// when `hook_is_current() == true`, so `skim doctor` subsequently reported
/// `Verified` for the wrong content.
///
/// After this fix:
/// - `skim init` prints "hook repaired" and regenerates the script.
/// - The script content matches freshly generated content (not the tampered bytes).
/// - `skim doctor` reports `Verified` (for the now-correct content).
#[test]
fn test_init_repairs_tampered_hook_not_launders() {
    let sandbox = Sandbox::new();
    let config = sandbox.claude_config();

    // Step 1: Fresh install.
    sandbox
        .skim()
        .args([
            "init",
            "--yes",
            "--agent",
            "claude-code",
            "--no-guidance",
            "--no-wrappers",
        ])
        .assert()
        .success();

    let script_path = config.join("hooks/skim-rewrite.sh");
    let manifest_path = config.join("hooks/skim-claude-code.sha256");
    assert!(script_path.exists(), "hook script must exist after init");
    assert!(manifest_path.exists(), "manifest must exist after init");

    // Capture the known-good content produced by the initial install.
    let good_content = fs::read(&script_path).expect("must be able to read hook script");

    // Step 2: Tamper — append one byte to the script while leaving the
    // version/commit markers unchanged, so hook_is_current() still returns true.
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&script_path)
            .expect("must be able to open hook script for appending");
        f.write_all(b"X").unwrap();
    }

    // Confirm the tamper is detectable: the script now differs from good_content.
    let tampered_content = fs::read(&script_path).unwrap();
    assert_ne!(
        good_content, tampered_content,
        "tampered script must differ from the original"
    );

    // Step 3: Re-run `skim init`. The self-heal path must REPAIR the script
    // (regenerate from source), NOT launder (hash-and-bless the tampered bytes).
    let out = sandbox
        .skim()
        .args([
            "init",
            "--yes",
            "--agent",
            "claude-code",
            "--no-guidance",
            "--no-wrappers",
        ])
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "init after tamper must succeed, got:\n{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("hook repaired"),
        "init must report 'hook repaired' for a tampered script, got:\n{stdout}"
    );

    // Step 4: The on-disk script must now match the known-good content —
    // NOT the tampered bytes.
    let repaired_content = fs::read(&script_path).unwrap();
    assert_eq!(
        good_content, repaired_content,
        "repaired script content must match the freshly generated known-good content, \
         not the tampered bytes"
    );

    // Step 5: `skim doctor` must now report Verified (not Tampered).
    // This confirms that the manifest was recomputed from the repaired content.
    //
    // `Sandbox::skim` already runs doctor from the sandbox home, which is not a
    // git repo, so the staleness-vs-HEAD check skips. Prepend the test binary's
    // directory to PATH so the PATH scan does not spuriously report drift from
    // an unrelated release build.
    let doctor_out = sandbox
        .skim()
        .arg("doctor")
        .env("PATH", common::hermetic_path())
        .output()
        .unwrap();

    let doctor_stdout = String::from_utf8_lossy(&doctor_out.stdout);
    assert!(
        doctor_out.status.success(),
        "skim doctor must exit 0 after repair, got:\n{doctor_stdout}"
    );
    assert!(
        !doctor_stdout.contains("tampered"),
        "skim doctor must NOT report tampered after repair, got:\n{doctor_stdout}"
    );
}

// ============================================================================
// Dev mode is a property of the COMMAND, not sticky state (ADR-014)
// ============================================================================

/// The dev declaration an installed hook script carries.
///
/// Duplicated from `cmd::hooks::HOOK_DEV_MARKER`, which is `pub(crate)` inside a
/// bin-only crate and unreachable from an integration test. The duplication is
/// the point: this literal is the on-disk contract, so a test that followed the
/// production constant could never fail on a format change.
const DEV_MARKER_LINE: &str = "export SKIM_HOOK_DEV=1";

/// Install a hook, then leave it with NO integrity manifest — and, when
/// `declare_dev`, with the dev declaration appended.
///
/// Deleting the manifest is what makes this pair discriminating. With a manifest
/// present, appending the marker yields `Tampered`, and the pre-existing repair
/// path regenerates the script for a reason that has nothing to do with the
/// mode — so a passing test would prove nothing about `mode_matches`. With the
/// manifest gone the verdict is `NoManifest`, whose `create_hook_script` arm
/// SKIPS the write and re-stamps the on-disk bytes; the mode term is then the
/// only thing that can send the same script down the regeneration path instead.
fn install_then_declare(sandbox: &Sandbox, declare_dev: bool) -> std::path::PathBuf {
    let config = sandbox.claude_config();
    sandbox
        .skim()
        .args([
            "init",
            "--yes",
            "--agent",
            "claude-code",
            "--no-guidance",
            "--no-wrappers",
        ])
        .assert()
        .success();

    let script_path = config.join("hooks/skim-rewrite.sh");
    if declare_dev {
        let current = fs::read_to_string(&script_path).unwrap();
        fs::write(&script_path, format!("{current}{DEV_MARKER_LINE}\n")).unwrap();
    }
    fs::remove_file(config.join("hooks/skim-claude-code.sha256")).unwrap();
    script_path
}

/// `skim init` with no dev request must STRIP a dev declaration from the
/// installed script.
///
/// This is the counterweight to the commit-gate waiver and the reason
/// `mode_matches` exists as its own term: without it, a script that declares dev
/// mode survives every subsequent `skim init`, so the declaration becomes sticky
/// state and the feature would need an undo flag. ADR-014 rules that dev mode is
/// a property of the COMMAND — re-running the installer without the flag reverts
/// to strict pinning.
#[test]
fn test_init_without_dev_request_strips_a_dev_declaration() {
    let sandbox = Sandbox::new();
    let script_path = install_then_declare(&sandbox, true);

    let declared = fs::read_to_string(&script_path).unwrap();
    assert!(
        declared.contains("SKIM_HOOK_DEV"),
        "setup must leave the declaration in the script"
    );

    let out = sandbox
        .skim()
        .args([
            "init",
            "--yes",
            "--agent",
            "claude-code",
            "--no-guidance",
            "--no-wrappers",
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(out.status.success(), "init must succeed, got:\n{stdout}");
    let reverted = fs::read_to_string(&script_path).unwrap();
    assert!(
        !reverted.contains("SKIM_HOOK_DEV"),
        "a plain `skim init` must rewrite the script back to strict, got:\n{stdout}"
    );
    assert!(
        stdout.contains("hook changed (dev-pinned -> pinned)"),
        "the mode mismatch must send the script down the write path, not the \
         skip-and-re-stamp path, got:\n{stdout}"
    );
}

/// The control: identical setup MINUS the declaration takes the skip path.
///
/// Without this, the test above could be passing because a missing manifest
/// alone forces a rewrite — which would make `mode_matches` unobservable and the
/// assertion vacuous.
#[test]
fn test_init_without_a_declaration_still_takes_the_skip_path() {
    let sandbox = Sandbox::new();
    let script_path = install_then_declare(&sandbox, false);
    let before = fs::read(&script_path).unwrap();

    let out = sandbox
        .skim()
        .args([
            "init",
            "--yes",
            "--agent",
            "claude-code",
            "--no-guidance",
            "--no-wrappers",
        ])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);

    assert!(out.status.success(), "init must succeed, got:\n{stdout}");
    assert!(
        stdout.contains("Claude Code: no change"),
        "a strict script with no manifest must be skipped and re-stamped, not \
         rewritten — otherwise the test above proves nothing, got:\n{stdout}"
    );
    assert_eq!(fs::read(&script_path).unwrap(), before);
    assert!(
        sandbox
            .claude_config()
            .join("hooks/skim-claude-code.sha256")
            .is_file()
    );
}

// ============================================================================
// `skim init --dev`
// ============================================================================

/// Run `skim init` in `sandbox`, with `--dev` when asked, and return stdout.
///
/// Nothing is done here to keep the old-hook cleanup away from the repository
/// this test binary runs from: [`Sandbox::skim`] pins the cwd to the sandbox
/// home for every invocation in this file, so with no `.git` above the sandbox
/// there is no project root and no hook is rewritten. This used to be applied at
/// three call sites and missed at the other thirty-odd.
fn run_init(sandbox: &Sandbox, dev: bool) -> String {
    let mut cmd = sandbox.skim();
    cmd.args(["init", "--agent", "claude-code", "--no-guidance"]);
    if dev {
        cmd.arg("--dev");
    }
    cmd.arg("--no-wrappers");
    let out = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(out.status.success(), "init must succeed, got:\n{stdout}");
    stdout
}

/// `--dev` writes the declaration, and writes the manifest OVER it.
///
/// The manifest coverage is what makes the declaration meaningful:
/// `honour_dev_declaration` requires `ScriptIntegrity::Verified`, so a marker
/// the hash did not cover could be appended by anyone holding a write handle to
/// the script and would buy a self-asserted exemption (PF-016). Proven by the
/// re-run below rather than by re-hashing here: a manifest that did not cover
/// the marker classifies as `Tampered`, which takes the repair path and prints
/// "hook repaired" instead of skipping.
#[test]
fn test_init_dev_writes_a_manifest_covered_declaration() {
    let sandbox = Sandbox::new();
    run_init(&sandbox, true);

    let script_path = sandbox.claude_config().join("hooks/skim-rewrite.sh");
    let script = fs::read_to_string(&script_path).unwrap();
    assert!(
        script.contains("SKIM_HOOK_DEV"),
        "`--dev` must write the declaration:\n{script}"
    );
    assert!(
        script.contains("export SKIM_HOOK_BINARY=") && script.contains("export SKIM_HOOK_COMMIT="),
        "a dev install is still a pinned install carrying its real commit:\n{script}"
    );

    let second = run_init(&sandbox, true);
    assert!(
        !second.contains("hook repaired"),
        "the manifest must cover the declaration, or the re-run repairs a tamper:\n{second}"
    );
}

/// THE FAST-PATH MEASUREMENT. A repeat `skim init --dev` must reach
/// "Claude Code: no change", which requires EVERY fast-path term to hold —
/// including `mode_matches` (the script declares what the command asked for) and
/// `integrity_verified` (the manifest covers the declaration). A full reinstall
/// here would rewrite the script, back up `settings.json`, and re-run guidance.
#[test]
fn test_init_dev_twice_takes_the_already_up_to_date_fast_path() {
    let sandbox = Sandbox::new();
    run_init(&sandbox, true);
    let second = run_init(&sandbox, true);

    assert!(
        second.contains("Claude Code: no change"),
        "a repeat dev install must take the fast path:\n{second}"
    );
    assert!(
        !sandbox.claude_config().join("settings.json.bak").exists(),
        "the fast path must not reach the settings backup"
    );
}

/// The revert, through the flag's ABSENCE. There is no `--undev`: re-running the
/// installer without `--dev` is the undo, and the transition is reported rather
/// than performed silently (ADR-014 — dev mode is a property of the command).
#[test]
fn test_init_without_dev_reverts_and_reports_the_transition() {
    let sandbox = Sandbox::new();
    run_init(&sandbox, true);

    let reverted = run_init(&sandbox, false);
    assert!(
        reverted.contains("dev-pinned -> pinned"),
        "the revert must be reported, not silent:\n{reverted}"
    );

    let script_path = sandbox.claude_config().join("hooks/skim-rewrite.sh");
    let script = fs::read_to_string(&script_path).unwrap();
    assert!(
        !script.contains("SKIM_HOOK_DEV"),
        "a plain `skim init` must strip the declaration:\n{script}"
    );

    // And the reverted install is itself steady state — the revert does not
    // leave something that reinstalls forever.
    let third = run_init(&sandbox, false);
    assert!(
        third.contains("Claude Code: no change"),
        "a reverted install must settle on the fast path:\n{third}"
    );
}

/// The forward transition is reported the same way, so the output never has to
/// be read as "v2.14.0 -> v2.14.0" to learn what changed.
#[test]
fn test_init_dev_reports_the_switch_from_strict() {
    let sandbox = Sandbox::new();
    run_init(&sandbox, false);

    let switched = run_init(&sandbox, true);
    assert!(
        switched.contains("pinned -> dev-pinned"),
        "switching to dev must be reported:\n{switched}"
    );
}

/// `--dev` must fan out to EVERY detected agent, exactly like any other
/// `skim init`. Narrowing it would defeat the feature: several agents' hooks pin
/// the same binary, so leaving three strict while one is dev keeps `skim doctor`
/// at exit 1 and the developer is no better off.
#[test]
fn test_init_dev_fans_out_to_every_detected_agent() {
    let sandbox = Sandbox::new();
    let claude = sandbox.claude_config();
    let gemini = sandbox.config_dir(".gemini");

    // No `--agent`: auto-detect mode, which is the fan-out path.
    let out = sandbox
        .skim()
        .args(["init", "--no-guidance", "--no-wrappers", "--dev"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "fan-out init must succeed:\n{stdout}");

    for config in [&claude, &gemini] {
        let script = fs::read_to_string(config.join("hooks/skim-rewrite.sh")).unwrap_or_else(|e| {
            panic!(
                "{} must have a hook script: {e}\n{stdout}",
                config.display()
            )
        });
        assert!(
            script.contains("SKIM_HOOK_DEV"),
            "every detected agent must get the dev declaration, {} did not:\n{script}",
            config.display()
        );
    }
}

// ============================================================================
// Fix: --project --wrappers mutual exclusion
// ============================================================================

/// `skim init --project --wrappers` must be rejected at parse time with an
/// actionable error message — not silently accepted while installing zero
/// wrappers.
///
/// Before this fix, `--project` silently suppressed wrapper installation
/// (`if !flags.project { maybe_install_wrappers(...) }`) with no diagnostic,
/// matching the shape of the existing `--permissions + --project` guard.
#[test]
fn test_init_project_and_wrappers_is_rejected() {
    let sandbox = Sandbox::new();

    let out = sandbox
        .skim()
        .args([
            "init",
            "--yes",
            "--agent",
            "claude-code",
            "--project",
            "--wrappers",
        ])
        .output()
        .unwrap();

    assert!(
        !out.status.success(),
        "--project --wrappers must fail, but it succeeded"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    let combined = format!("{stderr}{}", String::from_utf8_lossy(&out.stdout));
    assert!(
        combined.contains("mutually exclusive"),
        "--project --wrappers must report a mutual-exclusion error, got:\n{combined}"
    );
}

// ============================================================================
// Hermeticity guards (PF-017)
// ============================================================================
//
// PF-017's durable lesson is that sandboxing an installer's own tests is a
// convention, and a convention that must be remembered is one that will be
// forgotten: five days after the first fix shipped, a new test hand-rolled its
// own env block and dropped two variables from it. The tests below turn the
// convention into a failure. They guard different things and none subsumes the
// others — the first catches a test in THIS file that escapes the sandbox, the
// second catches one in any installer test file (`cli_init*`/`cli_integrity*`),
// and the last catches a sandbox that has stopped covering the program.

/// The invocation-builder spellings that escape the sandbox, and what each one
/// does wrong.
///
/// Every needle is assembled from fragments. Spelled out whole, a needle would
/// match its own text in this file — which both file-scanning guards read as
/// data — and they would fail on themselves rather than on a real violation.
const ESCAPING_NEEDLES: &[(&str, &str)] = &[
    (
        concat!("common::", "skim()"),
        "builds an UNSANDBOXED command against the real $HOME",
    ),
    (
        concat!("common::", "skim_with_analytics"),
        "writes to a caller-chosen analytics DB rather than the sandbox's",
    ),
    (
        concat!("cargo", "_bin"),
        "resolves the binary directly, skipping the sandbox env block",
    ),
    (
        concat!("Command", "::new("),
        "constructs a bare command that inherits the host environment",
    ),
];

/// Guard: every `skim` invocation in this file is built by [`Sandbox`], and that
/// constructor still pins the working directory.
///
/// `skim init --uninstall` with no `--agent` removes wrapper symlinks and
/// guidance files for every configured agent, so an unsandboxed invocation here
/// does not read the developer's home directory — it deletes from it. There is
/// no consent gate on that path to catch the mistake later. The cwd is the same
/// class of hazard reached through a different door: `skim init` writes git hooks
/// into whatever repository encloses the cwd, which no `$HOME` redirect covers.
#[test]
fn test_every_invocation_in_this_file_is_sandboxed() {
    let source = include_str!("cli_init.rs");

    /// Sandboxed, but the wrong layer: legitimate elsewhere, so it is a rule
    /// about this file rather than an escape [`ESCAPING_NEEDLES`] can carry.
    const WRONG_LAYER: (&str, &str) = (
        concat!("common::", "skim_sandboxed_with_bin"),
        "is the low-level builder — go through Sandbox::skim",
    );

    for (needle, why) in ESCAPING_NEEDLES.iter().copied().chain([WRONG_LAYER]) {
        assert!(
            !source.contains(needle),
            "cli_init.rs uses `{needle}`, which {why}. Build every invocation \
             with `Sandbox::skim()` / `Sandbox::init()` instead — a global \
             `skim init --uninstall` DELETES real agent config (PF-017)."
        );
    }

    // The cwd axis, pinned at this file's chokepoint. No environment variable
    // can confine it: `skim init` walks ancestors of the process cwd for a
    // project root and rewrites the git hooks in it, so an invocation left at the
    // cargo-supplied cwd edits the real post-commit, post-merge and
    // post-checkout hooks of the skim clone this test binary was built from.
    // Assembled from fragments for the same reason as the
    // needles above — spelled whole, this assertion would satisfy itself.
    let cwd_pin = concat!("cmd.current_dir(self.", "home());");
    assert!(
        source.contains(cwd_pin),
        "`Sandbox::skim` must pin the cwd to the sandbox home (`{cwd_pin}`), \
         which has no `.git` above it. Without the pin every install in this \
         file reaches the repository the test binary runs from."
    );

    // Exactly one call to the sandboxed constructor: the one in `Sandbox::skim`.
    // A second call site is a second sandbox definition waiting to drift.
    let sandboxed = concat!("common::", "skim_sandboxed(");
    let call_sites = source.matches(sandboxed).count();
    assert_eq!(
        call_sites, 1,
        "`{sandboxed}` must appear exactly once in cli_init.rs (inside \
         `Sandbox::skim`), found {call_sites}."
    );

    // Setting a variable the sandbox owns re-opens the hole the sandbox closes:
    // a hand-rolled override is the exact shape PF-017 caught the second time.
    for (var, _) in common::SANDBOX_REDIRECTED_VARS {
        let needle = format!(".env(\"{var}\"");
        assert!(
            !source.contains(&needle),
            "cli_init.rs sets `{var}` by hand, but the sandbox already redirects \
             it. Use the matching `Sandbox` accessor for that path instead."
        );
    }
}

/// An installer test file that still contains unsandboxed invocations, with the
/// exact number measured today.
///
/// An explicit, named list rather than a narrowed scan: a scan that quietly
/// covers one file is how the escape survived in the first place. Each entry is
/// pinned by [`test_sandbox_exclusions_still_measure_their_documented_count`],
/// so it cannot outlive the invocations it excuses.
struct SandboxExclusion {
    /// File name directly under `crates/rskim/tests`.
    file: &'static str,
    /// The needle, spelled exactly as [`ESCAPING_NEEDLES`] assembles it.
    needle: &'static str,
    /// Occurrences measured today — a pin, not an upper bound.
    count: usize,
    /// What the invocations reach, and why they are not fixed here.
    reason: &'static str,
}

const SANDBOX_EXCLUSIONS: &[SandboxExclusion] = &[SandboxExclusion {
    file: "cli_init_copilot_migrate.rs",
    needle: concat!("common::", "skim()"),
    count: 3,
    reason: "installs and uninstalls Copilot artifacts with only \
             COPILOT_CONFIG_DIR redirected, so guidance files, wrapper \
             symlinks and the cache outside that one directory are still \
             the developer's own",
}];

/// Guard: every installer test file is sandboxed, not just this one.
///
/// "Installer test file" is [`INSTALLER_TEST_PREFIXES`], which is `cli_init*`
/// **and** `cli_integrity*` — the test keeps its historical name, but its scope
/// is whatever that list says.
///
/// The predecessor of this test scanned `include_str!("cli_init.rs")` — its own
/// source — while its failure message universalised from it ("Build every
/// invocation with `Sandbox::skim()`"). It was therefore structurally blind to
/// its siblings, which is where the unsandboxed invocations actually were:
/// eleven in `cli_init_permissions.rs` and three in
/// `cli_init_copilot_migrate.rs`, every one an installer pointed at the
/// developer's real `$HOME`. The eleven are closed — that file is now covered
/// by this guard with no exclusion — and the three remain in
/// [`SANDBOX_EXCLUSIONS`].
///
/// The scan that replaced it inherited a narrower blindness: it matched on the
/// name `cli_init`, and `cli_integrity.rs` — an install/tamper/uninstall suite —
/// is not named that. Its two unsandboxed invocations are closed and the prefix
/// list now covers the file, again with no exclusion.
#[test]
fn test_every_init_test_file_is_sandboxed() {
    let tests_root = tests_root();
    let files = init_test_files(&tests_root);
    assert!(
        files.len() >= 4,
        "found {} installer test sources under {} (prefixes: {:?}), expected at \
         least the four that exist today — a filter that stopped matching must \
         not let this guard pass vacuously",
        files.len(),
        tests_root.display(),
        INSTALLER_TEST_PREFIXES
    );

    // Assembled from fragments like the needles: spelled whole in a message,
    // this would be a second call site of the sandboxed builder as far as
    // `test_every_invocation_in_this_file_is_sandboxed` can tell.
    let builder = concat!("common::", "skim_sandboxed(home)");

    for path in &files {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_else(|| panic!("{} has no file name", path.display()));
        let body = fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));

        for (needle, why) in ESCAPING_NEEDLES.iter().copied() {
            if SANDBOX_EXCLUSIONS
                .iter()
                .any(|e| e.file == name && e.needle == needle)
            {
                continue; // pinned by the self-retiring guard below
            }
            let found = body.matches(needle).count();
            assert_eq!(
                found, 0,
                "{name} uses `{needle}` {found}×, which {why}. Route every \
                 invocation through `{builder}` with a `TempDir` home: a global \
                 `skim init --uninstall` DELETES real agent config, and \
                 `skim init` rewrites the git hooks of whatever repository \
                 encloses the cwd (PF-017)."
            );
        }
    }

    // The cwd axis is closed for all of them at once in the shared builder —
    // including the files excluded above, which is why the exclusions are about
    // `$HOME` and not about the repository. Assembled from fragments so this
    // assertion cannot be satisfied by its own text.
    let shared_path = tests_root.join("common/mod.rs");
    let shared = fs::read_to_string(&shared_path)
        .unwrap_or_else(|e| panic!("failed to read {}: {e}", shared_path.display()));
    let shared_cwd_pin = concat!("c.current_dir(", "home);");
    assert!(
        shared.contains(shared_cwd_pin),
        "`skim_sandboxed_with_bin` must pin the cwd to the sandbox home \
         (`{shared_cwd_pin}`). Without it every sandboxed install inherits the \
         cargo cwd and writes post-commit, post-merge and post-checkout hooks \
         into the skim clone the test binary was built from."
    );
}

/// Guard: each [`SANDBOX_EXCLUSIONS`] entry still measures exactly its count.
///
/// This is what makes the list self-retiring. Sandbox one more invocation and
/// this test goes red naming the entry to update; sandbox the last one and the
/// entry must be deleted, at which point
/// [`test_every_init_test_file_is_sandboxed`] covers the file with no further
/// edit. The pin also makes a typo impossible to ignore: a misspelled needle
/// measures zero and fails here, rather than silently excluding nothing.
#[test]
fn test_sandbox_exclusions_still_measure_their_documented_count() {
    let tests_root = tests_root();
    for excl in SANDBOX_EXCLUSIONS {
        let (file, needle, count, reason) = (excl.file, excl.needle, excl.count, excl.reason);
        assert!(
            ESCAPING_NEEDLES.iter().any(|(n, _)| *n == needle),
            "the exclusion for {file} names `{needle}`, which is not one of the \
             needles test_every_init_test_file_is_sandboxed checks — the entry \
             excludes nothing"
        );
        let path = tests_root.join(file);
        let body = fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        let found = body.matches(needle).count();
        assert_eq!(
            found, count,
            "{file} now contains `{needle}` {found}×, not the {count} pinned in \
             SANDBOX_EXCLUSIONS ({reason}). If you sandboxed some of them, \
             update the count; if you sandboxed all of them, DELETE this entry \
             — test_every_init_test_file_is_sandboxed then covers the file."
        );
    }
}

/// `crates/rskim/tests` — the directory the file-scanning guards walk.
fn tests_root() -> std::path::PathBuf {
    std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests"))
}

/// Name prefixes of the integration test files that drive the installer.
///
/// A prefix list rather than a single prefix, because the first scoping of this
/// guard used `cli_init` alone — and `cli_integrity.rs`, which installs, tampers
/// and uninstalls throughout, does not start with it. The two names share
/// `cli_int` and diverge one character later, which is close enough to read as
/// covered and is not. That file ran `skim init` against the developer's real
/// `$HOME`, with one agent config directory redirected and nothing else, for as
/// long as the filter was written that way.
///
/// A prefix is still the right shape for the entries themselves: a new
/// `cli_init_*.rs` or `cli_integrity_*.rs` file is covered the moment it is
/// added, which is the failure mode these guards exist to prevent. Widening this
/// list — rather than adding a [`SANDBOX_EXCLUSIONS`] entry — is also the rule
/// for the next file found outside it: an exclusion records a hole, a prefix
/// closes one.
const INSTALLER_TEST_PREFIXES: &[&str] = &["cli_init", "cli_integrity"];

/// The installer integration test files, via the bounded walk.
fn init_test_files(tests_root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut files: Vec<std::path::PathBuf> = rust_sources_under(tests_root)
        .into_iter()
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    INSTALLER_TEST_PREFIXES
                        .iter()
                        .any(|prefix| name.starts_with(*prefix))
                })
        })
        .collect();
    files.sort();
    files
}

/// Guard: the sandbox env block still accounts for every variable the program
/// reads.
///
/// A hand-maintained enumeration of overrides is always incomplete (PF-017), so
/// this checks the enumeration against the source rather than trusting it: each
/// env var the shipped binary reads must be redirected, pinned, removed, or
/// explicitly inherited. Adding an env read without classifying it fails here.
///
/// # Scope: every crate linked into the binary
///
/// `rskim` itself and its library dependencies (`rskim-core`, `rskim-compress`,
/// `rskim-tokens`). The all-features test build also links `rskim-contract` and
/// `rskim-proxy`. Release binaries do not enable the `proxy` feature.
/// Scanning the binary crate alone was not enough, and the justification for
/// doing so named one of the other crates it links: `rskim-tokens` reads
/// `ANTHROPIC_API_KEY`, invisible to that scope. `rskim-research` and
/// `rskim-bench` are deliberately out — neither is linked into the binary, so a
/// read there cannot reach a sandboxed invocation.
///
/// # `#[cfg(test)]` is out of scope
///
/// A variable only a unit test reads is not one the shipped binary reads, and
/// demanding a sandbox entry for it produces a false classification rather than
/// a real one: `CARGO_BIN_EXE_skim`, read only by this workspace's own test
/// modules, was filed in `SANDBOX_REMOVED_VARS` under a contract ("a host value
/// would leak session state into a test") that does not describe a cargo harness
/// variable, because that was the cheapest way to satisfy this guard. Both
/// shapes of test-only code are skipped: an inline `#[cfg(test)]` item, and a
/// whole file declared `#[cfg(test)] mod …;` by its parent.
#[test]
fn test_sandbox_env_block_classifies_every_env_var_the_binary_reads() {
    /// Indirect reads (`env::var(SOMETHING)`) whose argument is neither a string
    /// literal nor a resolvable `const`. `name` is the `|name: &str|` parameter
    /// of the `read` closures in `DetectionEnv::from_process` and
    /// `InstructionEnv::from_process`; their call sites are string literals and
    /// are covered by the `read("…")` pattern below.
    const EXPECTED_INDIRECT_READS: &[&str] = &["name"];

    /// Crate directories under the workspace `crates/`, per the scope note.
    const LINKED_CRATES: &[&str] = &[
        "rskim",
        "rskim-core",
        "rskim-compress",
        "rskim-tokens",
        "rskim-contract",
        "rskim-proxy",
    ];

    /// Reads that are unambiguously production code, used to detect a
    /// `#[cfg(test)]` skip that has begun swallowing live source. Skipping too
    /// much is the one failure of that scan which makes this guard weaker
    /// instead of noisier, so it gets an explicit tripwire.
    const PRODUCTION_SENTINELS: &[&str] = &["SKIM_CACHE_DIR", "CLAUDE_CONFIG_DIR"];

    let crates_root = std::path::Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/.."));
    let mut sources = Vec::new();
    for crate_name in LINKED_CRATES {
        let src_root = crates_root.join(crate_name).join("src");
        assert!(
            src_root.is_dir(),
            "{} is not a directory — a renamed or moved crate must not silently \
             shrink this guard's scope",
            src_root.display()
        );
        sources.extend(rust_sources_under(&src_root));
    }
    assert!(
        !sources.is_empty(),
        "found no Rust sources under {} — the guard would pass vacuously",
        crates_root.display()
    );

    // Two passes: consts first, because a read may resolve a const defined in
    // another file.
    let mut consts = BTreeMap::new();
    let mut bodies = Vec::with_capacity(sources.len());
    for path in &sources {
        let body = fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        collect_string_consts(&body, &mut consts);
        bodies.push(body);
    }

    let test_only = test_only_module_files(&sources, &bodies);
    let mut names = BTreeSet::new();
    let mut unresolved = BTreeSet::new();
    for (path, body) in sources.iter().zip(&bodies) {
        if test_only.contains(path) {
            continue;
        }
        collect_env_reads(body, &consts, &mut names, &mut unresolved);
    }

    for sentinel in PRODUCTION_SENTINELS {
        assert!(
            names.contains(*sentinel),
            "`{sentinel}` is read by production code but was not collected. The \
             `#[cfg(test)]` skip is over-reaching and swallowing live source, \
             which would let this guard pass by finding nothing."
        );
    }

    let unexpected: Vec<&String> = unresolved
        .iter()
        .filter(|ident| !EXPECTED_INDIRECT_READS.contains(&ident.as_str()))
        .collect();
    assert!(
        unexpected.is_empty(),
        "env var(s) read through an unresolvable expression: {unexpected:?}. \
         The sandbox cannot classify what it cannot name — give the variable a \
         `const NAME: &str = \"…\";` binding, or add the argument to \
         EXPECTED_INDIRECT_READS with a note on where its literals live."
    );

    // A variable must be in EXACTLY one table. Listing one in two tables is
    // silently resolved by whichever loop in `skim_sandboxed_with_bin` runs
    // last — a var in both REDIRECTED and REMOVED ends up removed, and the
    // union check below would still call it classified.
    let mut classified: BTreeSet<String> = BTreeSet::new();
    let tables = common::SANDBOX_REDIRECTED_VARS
        .iter()
        .map(|(var, _)| *var)
        .chain(common::SANDBOX_PINNED_VARS.iter().map(|(var, _)| *var))
        .chain(common::SANDBOX_REMOVED_VARS.iter().copied())
        .chain(common::SANDBOX_INHERITED_VARS.iter().copied());
    for var in tables {
        assert!(
            classified.insert(var.to_string()),
            "`{var}` appears in more than one sandbox table; the later loop in \
             `skim_sandboxed_with_bin` silently wins. Keep each variable in \
             exactly one table."
        );
    }

    let unclassified: Vec<&String> = names
        .iter()
        .filter(|name| !classified.contains(name.as_str()))
        .collect();
    assert!(
        unclassified.is_empty(),
        "env var(s) read by a crate linked into the skim binary with no sandbox \
         entry: {unclassified:?}. Add each to exactly one table in tests/common/mod.rs \
         — SANDBOX_REDIRECTED_VARS if it names a path that could reach real user \
         state, SANDBOX_REMOVED_VARS if a host value would leak session state \
         into a test, SANDBOX_PINNED_VARS if tests need a fixed value, or \
         SANDBOX_INHERITED_VARS with a written reason why the host value is safe."
    );
}

/// Collect `.rs` files under `root`, with explicit bounds on the walk.
///
/// The bounds are what make a symlink cycle fail loudly instead of hanging.
fn rust_sources_under(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    /// Upper bound on directories visited — the crate has well under 100.
    const MAX_DIRS: usize = 1024;
    /// Upper bound on files collected.
    const MAX_FILES: usize = 4096;

    let mut files = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    let mut dirs_visited: usize = 0;

    while let Some(dir) = pending.pop() {
        dirs_visited += 1;
        assert!(
            dirs_visited <= MAX_DIRS,
            "directory walk exceeded {MAX_DIRS} directories under {} — cycle?",
            root.display()
        );
        let entries = fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("failed to read dir {}: {e}", dir.display()));
        for entry in entries {
            let path = entry
                .unwrap_or_else(|e| panic!("failed to read entry in {}: {e}", dir.display()))
                .path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("rs") {
                assert!(
                    files.len() < MAX_FILES,
                    "collected more than {MAX_FILES} Rust sources under {}",
                    root.display()
                );
                files.push(path);
            }
        }
    }
    files
}

/// Record `const NAME: &str = "value";` bindings so an indirect env read
/// written as `env::var(NAME)` can be resolved back to its variable name.
fn collect_string_consts(source: &str, out: &mut BTreeMap<String, String>) {
    for line in source.lines() {
        let Some(idx) = line.find("const ") else {
            continue;
        };
        let rest = &line[idx + "const ".len()..];
        let Some((name, tail)) = rest.split_once(':') else {
            continue;
        };
        let Some((ty, value)) = tail.split_once('=') else {
            continue;
        };
        if ty.trim() != "&str" {
            continue;
        }
        let Some(value) = value.trim().strip_prefix('"') else {
            continue;
        };
        // Everything up to the closing quote; `split` always yields a first item.
        let value = value.split('"').next().unwrap_or_default();
        out.insert(name.trim().to_string(), value.to_string());
    }
}

/// Extract env-var names read by `source` into `names`, and the arguments of
/// reads that could not be resolved to a name into `unresolved`.
///
/// Reads inside a `#[cfg(test)]` item are not collected: they are not reads the
/// shipped binary makes, so requiring a sandbox classification for one asks for a
/// fiction. See [`cfg_test_regions`] for what counts as such an item, and
/// [`test_only_module_files`] for the whole-file case this cannot see.
fn collect_env_reads(
    source: &str,
    consts: &BTreeMap<String, String>,
    names: &mut BTreeSet<String>,
    unresolved: &mut BTreeSet<String>,
) {
    // `read(` is the `|name: &str|` closure both `from_process` impls use. It is
    // the ambiguous one — it also matches `fs::read("path")` — so only its
    // quoted form is taken, and only when the literal has env-var shape.
    const READ_CLOSURE: &str = "read(";
    const PATTERNS: &[&str] = &["env::var(", "env::var_os(", READ_CLOSURE];

    let test_regions = cfg_test_regions(source);

    for pattern in PATTERNS {
        for (idx, _) in source.match_indices(pattern) {
            if test_regions.iter().any(|region| region.contains(&idx)) {
                continue;
            }
            let rest = &source[idx + pattern.len()..];
            if let Some(quoted) = rest.strip_prefix('"') {
                let name = quoted.split('"').next().unwrap_or_default();
                if *pattern == READ_CLOSURE && !has_env_var_shape(name) {
                    continue;
                }
                names.insert(name.to_string());
            } else if *pattern != READ_CLOSURE {
                let ident: String = rest
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                match consts.get(&ident) {
                    Some(value) => {
                        names.insert(value.clone());
                    }
                    None => {
                        unresolved.insert(ident);
                    }
                }
            }
        }
    }
}

/// `SCREAMING_SNAKE_CASE` — the shape every env var this crate reads has.
fn has_env_var_shape(name: &str) -> bool {
    !name.is_empty()
        && name
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// The leading whitespace of `line`.
fn indent_of(line: &str) -> &str {
    &line[..line.len() - line.trim_start().len()]
}

/// Byte ranges of the `#[cfg(test)]` items in `source`.
///
/// Only the exact attribute `#[cfg(test)]`, alone on its line, is recognised.
/// `#[cfg(any(test, feature = "harness"))]` is deliberately NOT treated as
/// test-only: that item compiles into a production build whenever the feature is
/// enabled, so a read inside it still needs a sandbox entry.
///
/// Where an item ends is decided by lines, not by counting braces. A brace
/// counter would have to lex string literals and comments, or it ends a region
/// early on a `{` inside a fixture string — and the analogous mistake in the
/// other direction silently hides production code. Two rules cover every shape
/// in this workspace:
///
/// - an item whose first line ends in `;` (`mod tests;`, `use …;`) is that one
///   line, so a bodyless declaration cannot swallow the items that follow it;
/// - anything else opens a block, which ends at the first line whose indent
///   equals the attribute's and whose first character is `}`.
///
/// Both rules fail toward ending a region early, which makes the caller scan
/// more source rather than less. An unterminated block runs to the end of the
/// file, which is where `mod tests { … }` sits in every file here, and
/// `PRODUCTION_SENTINELS` is the tripwire for that one unsafe direction.
fn cfg_test_regions(source: &str) -> Vec<std::ops::Range<usize>> {
    /// The only attribute spelling that means "test builds only".
    const CFG_TEST: &str = "#[cfg(test)]";
    /// Upper bound on regions per file — two orders of magnitude above the
    /// largest file in the workspace, so a scan that fails to terminate on real
    /// input panics instead of growing without limit.
    const MAX_REGIONS: usize = 4096;

    /// What the scan is waiting for. Each variant carries the item's indent.
    enum State {
        /// Outside any `#[cfg(test)]` item.
        Idle,
        /// Saw the attribute; waiting for the item's first line to learn whether
        /// it is a bodyless declaration or a block.
        Pending(String),
        /// Inside a block; waiting for its closing brace.
        InBlock(String),
    }

    let mut regions: Vec<std::ops::Range<usize>> = Vec::new();
    let mut state = State::Idle;
    let mut start = 0usize;
    let mut offset = 0usize;

    // `split_inclusive` keeps the line terminator, so `offset` stays an exact
    // byte offset whatever the line endings are, and `trim_end` drops any `\r`.
    for raw in source.split_inclusive('\n') {
        let line_start = offset;
        offset += raw.len();
        let line = raw.trim_end();
        let trimmed = line.trim_start();

        state = match std::mem::replace(&mut state, State::Idle) {
            State::Idle if trimmed == CFG_TEST => {
                assert!(
                    regions.len() < MAX_REGIONS,
                    "more than {MAX_REGIONS} `{CFG_TEST}` items in one file — the \
                     scan is not terminating on real input"
                );
                start = line_start;
                State::Pending(indent_of(line).to_string())
            }
            State::Idle => State::Idle,
            // Further attributes, comments and blank lines belong to the same
            // item: `#[cfg(test)]` / `#[path = "x_tests.rs"]` / `mod tests;`.
            State::Pending(indent)
                if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("//") =>
            {
                State::Pending(indent)
            }
            State::Pending(_) if trimmed.ends_with(';') => {
                regions.push(start..offset);
                State::Idle
            }
            State::Pending(indent) => State::InBlock(indent),
            State::InBlock(indent)
                if indent_of(line) == indent.as_str() && trimmed.starts_with('}') =>
            {
                regions.push(start..offset);
                State::Idle
            }
            State::InBlock(indent) => State::InBlock(indent),
        };
    }
    if !matches!(state, State::Idle) {
        regions.push(start..source.len());
    }
    regions
}

/// Source files whose whole content is a module their parent declares
/// `#[cfg(test)]`.
///
/// [`cfg_test_regions`] structurally cannot see these: the gate is written at
/// the `mod` declaration in the parent, so the module file itself carries no
/// `#[cfg(test)]` anywhere in it. `cmd/search/run_tests.rs` is such a file. A
/// file like it may read an environment variable, such as the cargo-supplied
/// `CARGO_BIN_EXE_skim`, that the shipped binary never reads.
///
/// A declaration whose resolved path is not among `sources` is ignored rather
/// than asserted on: `#[path]` resolution and the `mod.rs`-versus-plain-module
/// rules are subtle, and a resolution miss must fail toward scanning a file,
/// never toward skipping one.
fn test_only_module_files(
    sources: &[std::path::PathBuf],
    bodies: &[String],
) -> BTreeSet<std::path::PathBuf> {
    const CFG_TEST: &str = "#[cfg(test)]";
    const PATH_ATTR: &str = "#[path = \"";

    let known: BTreeSet<&std::path::Path> = sources.iter().map(|path| path.as_path()).collect();
    let mut out = BTreeSet::new();

    for (path, body) in sources.iter().zip(bodies) {
        let Some(dir) = path.parent() else { continue };
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let mut pending = false;
        let mut path_attr: Option<&str> = None;

        for line in body.lines() {
            let trimmed = line.trim();
            if !pending {
                if trimmed == CFG_TEST {
                    pending = true;
                    path_attr = None;
                }
                continue;
            }
            if trimmed.is_empty() || trimmed.starts_with("//") {
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix(PATH_ATTR) {
                path_attr = rest.split('"').next();
                continue;
            }
            if trimmed.starts_with('#') {
                continue; // any other attribute on the same item
            }
            // The item itself. Only a bodyless `mod NAME;` gates another FILE;
            // an inline `mod tests {` is `cfg_test_regions`' job.
            if let Some(name) = bodyless_module_name(trimmed) {
                let resolved = match path_attr {
                    // `#[path]` on a module outside an inline block resolves
                    // against the declaring file's own directory.
                    Some(relative) => dir.join(relative),
                    // Otherwise `mod.rs` and `lib.rs` declare siblings, and any
                    // other file declares children of its own subdirectory.
                    None if stem == "mod" || stem == "lib" => dir.join(format!("{name}.rs")),
                    None => dir.join(stem).join(format!("{name}.rs")),
                };
                if known.contains(resolved.as_path()) {
                    out.insert(resolved);
                }
            }
            pending = false;
        }
    }
    out
}

/// The module name in a bodyless declaration (`pub(crate) mod test_utils;`).
///
/// `None` for an inline module (`mod tests {`) and for every other item, because
/// only a bodyless declaration names a separate file.
fn bodyless_module_name(trimmed: &str) -> Option<&str> {
    let mut tokens = trimmed.split_whitespace();
    let first = tokens.next()?;
    if first != "mod" {
        // A visibility token may precede it: `pub`, `pub(crate)`, `pub(super)`.
        if !first.starts_with("pub") || tokens.next()? != "mod" {
            return None;
        }
    }
    let name = tokens.next()?.strip_suffix(';')?;
    if tokens.next().is_some() || name.is_empty() {
        return None;
    }
    name.chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_')
        .then_some(name)
}

// ============================================================================
// Cursor has no global guidance file
// ============================================================================

/// A `.cursorrules` file that holds an old skim block between user text.
const CURSORRULES_WITH_BLOCK: &str = "# User rules\n\n<!-- skim-start v1.0.0 -->\nold guidance\n<!-- skim-end -->\n\n# More user rules\n";

/// The line that a global run with Cursor prints instead of writing a file.
const CURSOR_GLOBAL_NOTE: &str = "Note: Cursor has no global guidance file. \
     In a repository, run `skim init --agent cursor --project` to add it.";
const CURSOR_GLOBAL_REPORT: &str = "no global guidance file \
     (in a repository, run `skim init --agent cursor --project`)";

/// A global init with Cursor writes nothing in the current folder, leaves a
/// `.cursorrules` file as it is, and prints the project command.
#[test]
fn test_global_init_with_cursor_writes_nothing_in_the_cwd_and_prints_the_project_command() {
    let sandbox = Sandbox::bare();
    sandbox.config_dir(".cursor");
    let project = sandbox.project_dir("proj");
    fs::write(project.join(".cursorrules"), CURSORRULES_WITH_BLOCK).unwrap();
    let before = snapshot_tree(&project);

    sandbox
        .init()
        .args(["--yes", "--agent", "cursor"])
        .current_dir(&project)
        .assert()
        .success()
        .stdout(predicate::str::contains(CURSOR_GLOBAL_REPORT))
        .stderr(predicate::str::contains("Using project scope").not());

    for extra in [None, Some("--dry-run")] {
        let (no_change, note) = if extra.is_some() {
            ("[dry-run] No change", CURSOR_GLOBAL_NOTE)
        } else {
            ("Cursor: no change", CURSOR_GLOBAL_REPORT)
        };
        sandbox
            .init()
            .args(["--yes", "--agent", "cursor"])
            .args(extra)
            .current_dir(&project)
            .assert()
            .success()
            .stdout(predicate::str::contains(no_change))
            .stdout(predicate::str::contains(note));
    }
    assert_eq!(snapshot_tree(&project), before);
}

/// The dry-run of a global Cursor init prints the same line and writes nothing.
#[test]
fn test_dry_run_of_a_global_init_with_cursor_prints_the_project_command() {
    let sandbox = Sandbox::bare();
    sandbox.config_dir(".cursor");
    let project = sandbox.project_dir("proj");
    fs::write(project.join(".cursorrules"), CURSORRULES_WITH_BLOCK).unwrap();
    let before = snapshot_tree(&project);
    let home_before = snapshot_tree(sandbox.home());

    sandbox
        .init()
        .args(["--yes", "--dry-run", "--agent", "cursor"])
        .current_dir(&project)
        .assert()
        .success()
        .stdout(predicate::str::contains(CURSOR_GLOBAL_NOTE));

    assert_eq!(snapshot_tree(&project), before);
    assert_eq!(snapshot_tree(sandbox.home()), home_before);
}

/// A global uninstall with Cursor leaves the current folder as it is: the
/// `.cursorrules` file keeps its block and the project rule file stays.
#[test]
fn test_global_uninstall_with_cursor_leaves_the_cwd_unchanged() {
    let sandbox = Sandbox::bare();
    sandbox.config_dir(".cursor");
    sandbox
        .init()
        .args(["--yes", "--agent", "cursor"])
        .assert()
        .success();
    let project = sandbox.project_dir("proj");
    fs::write(project.join(".cursorrules"), CURSORRULES_WITH_BLOCK).unwrap();
    fs::create_dir_all(project.join(".cursor/rules")).unwrap();
    fs::write(project.join(".cursor/rules/skim.mdc"), "my own rule\n").unwrap();
    let before = snapshot_tree(&project);

    sandbox
        .init()
        .args(["--uninstall", "--yes", "--agent", "cursor"])
        .current_dir(&project)
        .assert()
        .success()
        .stdout(predicate::str::contains("skim hook has been uninstalled"))
        .stdout(predicate::str::contains("Cleaned legacy .cursorrules markers").not());

    assert_eq!(snapshot_tree(&project), before);
}

// ============================================================================
// The backup is named after the config file
// ============================================================================

/// Cursor backs up `hooks.json` to `hooks.json.bak`, and an old
/// `settings.json.bak` stays as it is.
#[test]
fn test_init_backs_up_cursor_hooks_json_to_hooks_json_bak() {
    let sandbox = Sandbox::bare();
    let cursor = sandbox.config_dir(".cursor");
    fs::write(cursor.join("hooks.json"), "{\"version\":1}\n").unwrap();
    fs::write(cursor.join("settings.json.bak"), "an older backup\n").unwrap();

    sandbox
        .init()
        .args(["--yes", "--agent", "cursor"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "hooks.json (copy: hooks.json.bak)",
        ));

    assert_eq!(
        fs::read_to_string(cursor.join("hooks.json.bak")).unwrap(),
        "{\"version\":1}\n"
    );
    assert_eq!(
        fs::read_to_string(cursor.join("settings.json.bak")).unwrap(),
        "an older backup\n",
        "an old settings.json.bak must stay as it is"
    );
}

/// Gemini keeps the name `settings.json.bak`.
#[test]
fn test_init_backs_up_gemini_settings_json_to_settings_json_bak() {
    let sandbox = Sandbox::bare();
    let gemini = sandbox.config_dir(".gemini");
    fs::write(gemini.join("settings.json"), "{\"theme\":\"dark\"}\n").unwrap();

    sandbox
        .init()
        .args(["--yes", "--agent", "gemini"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "settings.json (copy: settings.json.bak)",
        ));

    assert_eq!(
        fs::read_to_string(gemini.join("settings.json.bak")).unwrap(),
        "{\"theme\":\"dark\"}\n"
    );
}

/// The dry-run names the backup file of the agent and writes none.
#[test]
fn test_dry_run_names_the_backup_file_of_the_agent() {
    let sandbox = Sandbox::bare();
    let cursor = sandbox.config_dir(".cursor");
    fs::write(cursor.join("hooks.json"), "{}\n").unwrap();

    sandbox
        .init()
        .args(["--yes", "--dry-run", "--agent", "cursor"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Would back up"))
        .stdout(predicate::str::contains("hooks.json -> hooks.json.bak"));

    assert!(!cursor.join("hooks.json.bak").exists());
    assert!(!cursor.join("settings.json.bak").exists());
}

/// A link at the backup name stops the install, and the file that the link
/// names stays as it is.
#[test]
fn test_a_link_at_the_backup_name_stops_the_install() {
    let sandbox = Sandbox::bare();
    let project = sandbox.project_dir("proj");
    let cursor = project.join(".cursor");
    fs::create_dir_all(&cursor).unwrap();
    fs::write(cursor.join("hooks.json"), "{}\n").unwrap();
    let victim = sandbox.home().join("victim.txt");
    fs::write(&victim, "keep me\n").unwrap();
    std::os::unix::fs::symlink(&victim, cursor.join("hooks.json.bak")).unwrap();

    sandbox
        .init()
        .args(["--project", "--yes", "--agent", "cursor"])
        .current_dir(&project)
        .assert()
        .failure()
        .stderr(predicate::str::contains("hooks.json.bak"));

    assert_eq!(fs::read_to_string(&victim).unwrap(), "keep me\n");
    assert_eq!(
        fs::read_to_string(cursor.join("hooks.json")).unwrap(),
        "{}\n"
    );
    assert!(
        !cursor.join("rules/skim.mdc").exists(),
        "a stopped install must not write the guidance file"
    );
}

// ============================================================================
// A guidance file that two agents share
// ============================================================================

/// Install Codex and then Crush in `project`. Both rely on its `AGENTS.md`.
///
/// Crush itself makes the `.crush` folder in each project that it runs in.
fn install_codex_and_crush(sandbox: &Sandbox, project: &std::path::Path) {
    fs::create_dir(project.join(".crush")).unwrap();
    for agent in ["codex", "crush"] {
        sandbox
            .init()
            .args(["--project", "--yes", "--agent", agent])
            .current_dir(project)
            .assert()
            .success();
    }
}

/// Uninstall `agent` from `project`.
fn uninstall_project_agent(
    sandbox: &Sandbox,
    project: &std::path::Path,
    agent: &str,
) -> assert_cmd::assert::Assert {
    sandbox
        .init()
        .args(["--project", "--uninstall", "--yes", "--agent", agent])
        .current_dir(project)
        .assert()
        .success()
}

/// Uninstalling Crush keeps the block while Codex is set up. Uninstalling both
/// afterwards removes it and keeps the text of the user.
#[test]
fn test_uninstall_of_crush_keeps_the_agents_md_block_while_codex_is_set_up() {
    let sandbox = Sandbox::bare();
    let project = sandbox.project_dir("proj");
    fs::write(project.join("AGENTS.md"), "# My notes\n").unwrap();
    install_codex_and_crush(&sandbox, &project);
    let agents_md = project.join("AGENTS.md");

    uninstall_project_agent(&sandbox, &project, "crush").stdout(predicate::str::contains(
        "Note: kept guidance in AGENTS.md; Codex CLI still uses it",
    ));
    let kept = fs::read_to_string(&agents_md).unwrap();
    assert!(kept.contains("<!-- skim-start"), "{kept}");
    assert!(kept.contains("# My notes"), "{kept}");

    uninstall_project_agent(&sandbox, &project, "codex").stdout(predicate::str::contains(
        "Note: kept guidance in AGENTS.md; Crush still uses it",
    ));
    uninstall_project_agent(&sandbox, &project, "crush")
        .stdout(predicate::str::contains("kept guidance").not());
    let removed = fs::read_to_string(&agents_md).unwrap();
    assert!(!removed.contains("skim-start"), "{removed}");
    assert!(removed.contains("# My notes"), "{removed}");
}

/// Uninstalling Codex keeps the block while Crush is set up. Uninstalling Crush
/// afterwards removes the file, which held only the block.
#[test]
fn test_uninstall_of_codex_keeps_the_agents_md_block_while_crush_is_set_up() {
    let sandbox = Sandbox::bare();
    let project = sandbox.project_dir("proj");
    install_codex_and_crush(&sandbox, &project);
    let agents_md = project.join("AGENTS.md");

    uninstall_project_agent(&sandbox, &project, "codex").stdout(predicate::str::contains(
        "Note: kept guidance in AGENTS.md; Crush still uses it",
    ));
    assert!(
        fs::read_to_string(&agents_md)
            .unwrap()
            .contains("<!-- skim-start")
    );

    uninstall_project_agent(&sandbox, &project, "crush")
        .stdout(predicate::str::contains("kept guidance").not());
    assert!(
        !agents_md.exists(),
        "the last agent to leave removes a file that held only the block"
    );
}

/// With no other agent set up, the uninstall of Crush removes the block as before.
#[test]
fn test_uninstall_of_crush_removes_the_agents_md_block_when_codex_is_not_set_up() {
    let sandbox = Sandbox::bare();
    let project = sandbox.project_dir("proj");
    sandbox
        .init()
        .args(["--project", "--yes", "--agent", "crush"])
        .current_dir(&project)
        .assert()
        .success();
    assert!(project.join("AGENTS.md").exists());

    uninstall_project_agent(&sandbox, &project, "crush")
        .stdout(predicate::str::contains("kept guidance").not());

    assert!(!project.join("AGENTS.md").exists());
}

// ============================================================================
// Guidance-only agents (Kiro, Roo Code, Cline, Augment, Windsurf)
// ============================================================================

/// The guidance-only agents: name, root folder, guidance file and the
/// frontmatter that file starts with. Roots and files are relative to the home
/// folder.
const GUIDANCE_ONLY: &[(&str, &str, &str, &str)] = &[
    (
        "Kiro",
        ".kiro",
        ".kiro/steering/skim.md",
        "---\ninclusion: always\n---\n\n",
    ),
    ("Roo Code", ".roo", ".roo/rules/skim.md", ""),
    ("Cline", ".cline", ".cline/rules/skim.md", ""),
    ("Augment", ".augment", ".augment/rules/skim.md", ""),
    (
        "Windsurf",
        ".devin",
        ".devin/rules/skim.md",
        "---\ntrigger: always_on\n---\n\n",
    ),
];

/// Create the root folder of every guidance-only agent in the sandbox home.
fn create_guidance_only_roots(sandbox: &Sandbox) {
    for (_, root, _, _) in GUIDANCE_ONLY {
        sandbox.config_dir(root);
    }
}

/// The guidance file of a guidance-only agent, by its file path from the table.
fn guidance_only_file(sandbox: &Sandbox, file: &str) -> std::path::PathBuf {
    sandbox.home().join(file)
}

/// Every guidance-only agent has a file that starts with its own frontmatter,
/// holds the search section and has no hook text.
fn assert_guidance_only_files_written(sandbox: &Sandbox) {
    for (name, _, file, frontmatter) in GUIDANCE_ONLY {
        let text = fs::read_to_string(guidance_only_file(sandbox, file))
            .unwrap_or_else(|e| panic!("{name}: no guidance file {file}: {e}"));
        assert!(
            text.starts_with(&format!("{frontmatter}<!-- skim-start v")),
            "{name}: wrong start: {}",
            &text[..text.len().min(80)]
        );
        assert!(text.contains("### Search and read"), "{name}");
        assert!(
            !text.contains("### Command wrapping"),
            "{name}: hook text in the file of an agent with no hook"
        );
        assert!(text.ends_with("<!-- skim-end -->\n"), "{name}");
    }
}

fn assert_no_guidance_only_files(sandbox: &Sandbox) {
    for (name, _, file, _) in GUIDANCE_ONLY {
        assert!(
            !guidance_only_file(sandbox, file).exists(),
            "{name}: {file} must not exist"
        );
    }
}

/// With one agent detected, the guidance-only agents still get their files.
#[test]
fn test_init_writes_guidance_for_each_installed_guidance_only_agent() {
    let sandbox = Sandbox::new();
    create_guidance_only_roots(&sandbox);

    sandbox
        .init()
        .arg("--yes")
        .assert()
        .success()
        .stdout(predicate::str::contains("Kiro: instructions added to"))
        .stdout(predicate::str::contains("Windsurf: instructions added to"));

    assert_guidance_only_files_written(&sandbox);
}

/// With two agents detected (the loop, not the single-agent path), the
/// guidance-only agents still get their files.
#[test]
fn test_init_writes_guidance_for_guidance_only_agents_with_two_agents_detected() {
    let sandbox = Sandbox::new();
    sandbox.config_dir(".gemini");
    create_guidance_only_roots(&sandbox);

    sandbox.init().arg("--yes").assert().success();

    assert_guidance_only_files_written(&sandbox);
    assert!(sandbox.home().join(".gemini/GEMINI.md").exists());
}

/// A user whose only agent is a guidance-only one gets the file and exit 0.
#[test]
fn test_init_with_only_a_guidance_only_agent_writes_its_file_and_succeeds() {
    let sandbox = Sandbox::bare();
    sandbox.config_dir(".kiro");

    sandbox
        .init()
        .arg("--yes")
        .assert()
        .success()
        .stdout(predicate::str::contains("instructions added to"));

    let text = fs::read_to_string(sandbox.home().join(".kiro/steering/skim.md")).unwrap();
    assert!(text.starts_with("---\ninclusion: always\n---\n\n<!-- skim-start v"));
    for (_, root, _, _) in GUIDANCE_ONLY.iter().filter(|(name, ..)| *name != "Kiro") {
        assert!(
            !sandbox.home().join(root).exists(),
            "{root} must not be created"
        );
    }
}

/// With no agent and no guidance-only root, init fails and the message lists
/// every agent that skim looked for.
#[test]
fn test_init_with_no_agent_and_no_root_lists_the_guidance_only_agents() {
    let sandbox = Sandbox::bare();
    let before = snapshot_tree(sandbox.home());

    let assert = sandbox.init().arg("--yes").assert().failure();

    let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
    assert!(stderr.contains("No supported agents found"), "{stderr}");
    for (name, ..) in GUIDANCE_ONLY {
        assert!(stderr.contains(name), "{name} is not in: {stderr}");
    }
    assert_eq!(snapshot_tree(sandbox.home()), before);
}

/// Skim never creates a root folder, and never writes in the Cline folder under
/// `Documents`.
#[test]
fn test_init_never_creates_a_root_folder_or_writes_under_documents() {
    let sandbox = Sandbox::new();
    let documents = sandbox.config_dir("Documents/Cline/Rules");
    fs::write(documents.join("mine.md"), "my rule\n").unwrap();
    let documents_before = snapshot_tree(&sandbox.home().join("Documents"));

    sandbox.init().arg("--yes").assert().success();

    for (name, root, _, _) in GUIDANCE_ONLY {
        assert!(
            !sandbox.home().join(root).exists(),
            "{name}: {root} must not be created"
        );
    }
    assert_eq!(
        snapshot_tree(&sandbox.home().join("Documents")),
        documents_before
    );
}

/// Only a root folder that already exists gets a file.
#[test]
fn test_init_writes_only_the_agents_whose_root_exists() {
    let sandbox = Sandbox::new();
    sandbox.config_dir(".roo");

    sandbox.init().arg("--yes").assert().success();

    assert!(sandbox.home().join(".roo/rules/skim.md").is_file());
    for (name, root, _, _) in GUIDANCE_ONLY
        .iter()
        .filter(|(name, ..)| *name != "Roo Code")
    {
        assert!(
            !sandbox.home().join(root).exists(),
            "{name}: {root} must not be created"
        );
    }
}

/// `--agent`, `--project` and `--no-guidance` each leave the guidance-only
/// agents alone.
#[test]
fn test_init_skips_the_guidance_only_agents_under_agent_project_and_no_guidance() {
    for args in [
        vec!["--yes", "--agent", "claude-code"],
        vec!["--yes", "--project"],
        vec!["--yes", "--no-guidance"],
    ] {
        let sandbox = Sandbox::new();
        create_guidance_only_roots(&sandbox);
        let project = sandbox.project_dir("proj");

        sandbox
            .init()
            .args(&args)
            .current_dir(&project)
            .assert()
            .success();

        assert_no_guidance_only_files(&sandbox);
        for (name, root, _, _) in GUIDANCE_ONLY {
            assert!(
                snapshot_tree(&sandbox.home().join(root)).entries.is_empty(),
                "{name}: {root} changed under {args:?}"
            );
        }
    }
}

/// The dry-run names one file per guidance-only agent and writes nothing.
#[test]
fn test_dry_run_names_each_guidance_only_file_and_writes_nothing() {
    let sandbox = Sandbox::bare();
    create_guidance_only_roots(&sandbox);
    let before = snapshot_tree(sandbox.home());

    let assert = sandbox
        .init()
        .args(["--yes", "--dry-run"])
        .assert()
        .success();

    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    for (name, _, file, _) in GUIDANCE_ONLY {
        let line = format!(
            "[dry-run] Would inject guidance into {}",
            guidance_only_file(&sandbox, file).display()
        );
        assert!(stdout.contains(&line), "{name}: no {line:?} in: {stdout}");
    }
    assert_eq!(snapshot_tree(sandbox.home()), before);
}

/// After an install, the dry-run says the files are already current.
#[test]
fn test_dry_run_of_a_current_guidance_only_file_says_it_is_current() {
    let sandbox = Sandbox::bare();
    sandbox.config_dir(".roo");
    sandbox.init().arg("--yes").assert().success();

    sandbox
        .init()
        .args(["--yes", "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains("is already current"))
        .stdout(predicate::str::contains("Would inject guidance").not());
}

/// A second install leaves every guidance-only file byte-unchanged.
#[test]
fn test_init_twice_leaves_the_guidance_only_files_unchanged() {
    let sandbox = Sandbox::bare();
    create_guidance_only_roots(&sandbox);
    sandbox.init().arg("--yes").assert().success();
    let before = snapshot_tree(sandbox.home());

    let assert = sandbox.init().arg("--yes").assert().success();
    let stdout = std::str::from_utf8(&assert.get_output().stdout).unwrap();
    for (name, ..) in GUIDANCE_ONLY {
        assert!(stdout.contains(&format!(" {name}: no change")), "{stdout}");
    }

    assert_eq!(snapshot_tree(sandbox.home()), before);
}

/// A file with the skim name that the user wrote is not touched, by init or by
/// uninstall.
#[test]
fn test_a_guidance_only_file_without_skim_markers_is_left_alone() {
    let sandbox = Sandbox::bare();
    let steering = sandbox.config_dir(".kiro/steering");
    let mine = steering.join("skim.md");
    fs::write(&mine, "# My own steering\n").unwrap();

    sandbox
        .init()
        .arg("--yes")
        .assert()
        .success()
        .stdout(predicate::str::contains("holds no skim markers"));
    assert_eq!(fs::read_to_string(&mine).unwrap(), "# My own steering\n");

    sandbox
        .init()
        .args(["--uninstall", "--yes"])
        .assert()
        .success();
    assert_eq!(fs::read_to_string(&mine).unwrap(), "# My own steering\n");
}

/// An uninstall with one agent detected removes the guidance-only files.
#[test]
fn test_uninstall_removes_each_guidance_only_file_with_one_agent_detected() {
    let sandbox = Sandbox::new();
    create_guidance_only_roots(&sandbox);
    sandbox.init().arg("--yes").assert().success();
    assert_guidance_only_files_written(&sandbox);

    sandbox
        .init()
        .args(["--uninstall", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Removed guidance from"));

    assert_no_guidance_only_files(&sandbox);
}

/// An uninstall with no agent detected still removes the guidance-only files.
#[test]
fn test_uninstall_removes_each_guidance_only_file_with_no_agent_detected() {
    let sandbox = Sandbox::bare();
    create_guidance_only_roots(&sandbox);
    sandbox.init().arg("--yes").assert().success();
    assert_guidance_only_files_written(&sandbox);

    sandbox
        .init()
        .args(["--uninstall", "--yes"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Nothing to uninstall").not());

    assert_no_guidance_only_files(&sandbox);
    for (name, root, _, _) in GUIDANCE_ONLY {
        assert!(
            sandbox.home().join(root).is_dir(),
            "{name}: the root folder stays"
        );
    }
}

/// An uninstall with two agents detected removes the guidance-only files.
#[test]
fn test_uninstall_removes_each_guidance_only_file_with_two_agents_detected() {
    let sandbox = Sandbox::new();
    sandbox.config_dir(".gemini");
    create_guidance_only_roots(&sandbox);
    sandbox.init().arg("--yes").assert().success();

    sandbox
        .init()
        .args(["--uninstall", "--yes"])
        .assert()
        .success();

    assert_no_guidance_only_files(&sandbox);
}

/// The uninstall takes out only the block of a file that holds text of the user.
#[test]
fn test_uninstall_keeps_the_text_of_the_user_in_a_guidance_only_file() {
    let sandbox = Sandbox::bare();
    sandbox.config_dir(".cline");
    sandbox.init().arg("--yes").assert().success();
    let file = sandbox.home().join(".cline/rules/skim.md");
    let installed = fs::read_to_string(&file).unwrap();
    fs::write(&file, format!("{installed}\n# My own rule\n")).unwrap();

    sandbox
        .init()
        .args(["--uninstall", "--yes"])
        .assert()
        .success();

    let after = fs::read_to_string(&file).unwrap();
    assert!(after.contains("# My own rule"), "{after}");
    assert!(!after.contains("skim-start"), "{after}");
}

/// `--agent`, `--project` and `--no-guidance` each leave the files alone on
/// uninstall too.
#[test]
fn test_uninstall_skips_the_guidance_only_agents_under_agent_project_and_no_guidance() {
    for args in [
        vec!["--uninstall", "--yes", "--agent", "claude-code"],
        vec!["--uninstall", "--yes", "--project"],
        vec!["--uninstall", "--yes", "--no-guidance"],
    ] {
        let sandbox = Sandbox::new();
        create_guidance_only_roots(&sandbox);
        sandbox.init().arg("--yes").assert().success();
        let project = sandbox.project_dir("proj");

        sandbox
            .init()
            .args(&args)
            .current_dir(&project)
            .assert()
            .success();

        assert_guidance_only_files_written(&sandbox);
    }
}

/// The uninstall dry-run names each file and removes nothing.
#[test]
fn test_uninstall_dry_run_names_each_guidance_only_file_and_removes_nothing() {
    let sandbox = Sandbox::bare();
    create_guidance_only_roots(&sandbox);
    sandbox.init().arg("--yes").assert().success();
    let before = snapshot_tree(sandbox.home());

    let assert = sandbox
        .init()
        .args(["--uninstall", "--dry-run", "--yes"])
        .assert()
        .success();

    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    for (name, _, file, _) in GUIDANCE_ONLY {
        let line = format!(
            "[dry-run] Would remove guidance from {}",
            guidance_only_file(&sandbox, file).display()
        );
        assert!(stdout.contains(&line), "{name}: no {line:?} in: {stdout}");
    }
    assert_eq!(snapshot_tree(sandbox.home()), before);
}

/// Without `--yes` the uninstall lists the files and asks. A "no" removes
/// nothing.
#[test]
fn test_uninstall_asks_before_it_removes_guidance_only_files() {
    let sandbox = Sandbox::bare();
    sandbox.config_dir(".roo");
    sandbox.init().arg("--yes").assert().success();
    let file = sandbox.home().join(".roo/rules/skim.md");

    sandbox
        .init()
        .arg("--uninstall")
        .write_stdin("n\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("Remove guidance from"))
        .stdout(predicate::str::contains("Cancelled."));
    assert!(file.exists(), "a refused uninstall must keep the file");

    sandbox
        .init()
        .arg("--uninstall")
        .write_stdin("y\n")
        .assert()
        .success();
    assert!(!file.exists());
}

/// With no agent and no skim file, the uninstall message lists the agents.
#[test]
fn test_uninstall_with_nothing_to_remove_lists_the_guidance_only_agents() {
    let sandbox = Sandbox::bare();

    let assert = sandbox
        .init()
        .args(["--uninstall", "--yes"])
        .assert()
        .success();

    let stdout = String::from_utf8(assert.get_output().stdout.clone()).unwrap();
    assert!(stdout.contains("Nothing to uninstall"), "{stdout}");
    for (name, ..) in GUIDANCE_ONLY {
        assert!(stdout.contains(name), "{name} is not in: {stdout}");
    }
}

/// A folder that is read-only while the value lives. The mode is restored on
/// drop, also when a test panics.
struct ReadOnlyFolder(std::path::PathBuf);

impl ReadOnlyFolder {
    /// `None` when the user can still write to the folder (root): nothing fails
    /// there, so a test that needs a failing write cannot run.
    fn lock(path: &std::path::Path) -> Option<Self> {
        fs::set_permissions(path, fs::Permissions::from_mode(0o555)).unwrap();
        let locked = Self(path.to_path_buf());
        let probe = path.join("probe");
        if fs::write(&probe, "x").is_ok() {
            fs::remove_file(&probe).unwrap();
            return None;
        }
        Some(locked)
    }
}

impl Drop for ReadOnlyFolder {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
    }
}

/// A sandbox with no agent, one agent and two agents detected: the three ways
/// the auto-detect flow can end.
fn sandboxes_with_zero_one_and_two_agents() -> Vec<Sandbox> {
    let two = Sandbox::new();
    two.config_dir(".gemini");
    vec![Sandbox::bare(), Sandbox::new(), two]
}

/// A failed target is reported, the other targets are still written and the exit
/// code is not 0, whatever the number of detected agents.
#[test]
fn test_a_guidance_only_write_that_fails_is_reported_and_the_others_still_run() {
    for sandbox in sandboxes_with_zero_one_and_two_agents() {
        let kiro_steering = sandbox.config_dir(".kiro/steering");
        sandbox.config_dir(".roo");
        let Some(_locked) = ReadOnlyFolder::lock(&kiro_steering) else {
            return;
        };

        let assert = sandbox.init().arg("--yes").assert().failure();

        let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
        assert!(stderr.contains("Kiro: guidance failed"), "{stderr}");
        assert!(sandbox.home().join(".roo/rules/skim.md").is_file());
        assert!(!kiro_steering.join("skim.md").exists());
    }
}

/// A removal that fails is reported, the other files are still removed and the
/// exit code is not 0, whatever the number of detected agents.
#[test]
fn test_a_guidance_only_removal_that_fails_is_reported_and_the_others_still_run() {
    for sandbox in sandboxes_with_zero_one_and_two_agents() {
        let kiro_steering = sandbox.config_dir(".kiro/steering");
        sandbox.config_dir(".roo");
        sandbox.init().arg("--yes").assert().success();
        let Some(_locked) = ReadOnlyFolder::lock(&kiro_steering) else {
            return;
        };

        let assert = sandbox
            .init()
            .args(["--uninstall", "--yes"])
            .assert()
            .failure();

        let stderr = String::from_utf8(assert.get_output().stderr.clone()).unwrap();
        assert!(stderr.contains("Kiro: guidance removal failed"), "{stderr}");
        assert!(kiro_steering.join("skim.md").is_file());
        assert!(!sandbox.home().join(".roo/rules/skim.md").exists());
    }
}
