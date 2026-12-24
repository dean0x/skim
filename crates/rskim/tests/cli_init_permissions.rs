//! Integration tests for `skim init --permissions`.
//!
//! ## TTY constraint
//!
//! These tests use pipes for stdin. Check that a pipe cannot add allow entries.
//! See `cli_init_no_questions.rs` for the tests that use a real terminal.
//!
//! ## Isolation
//!
//! Every invocation here runs a REAL install, so every invocation goes through
//! [`common::skim_sandboxed`] — the single authoritative sandbox env block
//! (PF-017).  A per-agent `*_CONFIG_DIR` override alone does not isolate an
//! install: it names one directory and leaves `HOME` — and therefore
//! `~/.skim/bin`, `~/.cache/skim`, every *other* agent's config directory, and
//! the guidance files under it — resolving to the developer's own.  The working
//! directory is part of the sandbox for the same reason: an install runs
//! `remove_legacy_search_hooks`, which walks up from the process cwd and rewrites
//! `post-commit`/`post-merge`/`post-checkout` in the first repository it finds.
//! Left at the cwd cargo supplies, that is this clone.
//!
//! The sandbox already points every `*_CONFIG_DIR` inside that home, so these
//! tests name the directory an assertion is about with [`agent_config_dir`]
//! rather than re-setting the variable by hand.  A hand-rolled override of a
//! variable the sandbox owns is the shape `cli_init.rs`'s own guard rejects —
//! it is how PF-017 was re-opened the second time — and it is unnecessary here:
//! resolving the path through `common::SANDBOX_REDIRECTED_VARS` keeps the table
//! the single place the mapping is written down.

use predicates::prelude::*;
use tempfile::TempDir;
mod common;

/// A project with its own Git root in the sandbox.
fn git_project_dir(home: &TempDir) -> std::path::PathBuf {
    let project = home.path().join("project");
    std::fs::create_dir_all(project.join(".git")).expect("project .git must be creatable");
    project
}

/// Create the agent folder so that auto-detection includes it.
fn agent_config_dir(home: &TempDir, var: &str) -> std::path::PathBuf {
    let relative = common::SANDBOX_REDIRECTED_VARS
        .iter()
        .find(|(name, _)| *name == var)
        .map(|(_, relative)| *relative)
        .unwrap_or_else(|| panic!("{var} is not a sandbox-redirected variable"));
    let dir = common::sandbox_var_path(home.path(), relative);
    std::fs::create_dir_all(&dir).expect("agent config dir must be creatable");
    dir
}

// ============================================================================
// Non-TTY refusal: --permissions without a TTY must not write anything
// ============================================================================

/// Core non-TTY contract: `skim init --agent claude --permissions` on a
/// non-interactive stdin must exit 0 and write NO sidecar.
///
/// The TTY gate in the terminal check is the primary defense against prompt-injected
/// self-grant. This test verifies it fires on the integration path.
#[test]
fn test_permissions_non_tty_writes_nothing_claude() {
    let home = TempDir::new().unwrap();
    let cfg = agent_config_dir(&home, "CLAUDE_CONFIG_DIR");

    common::skim_sandboxed(home.path())
        .args(["init", "--agent", "claude", "--permissions"])
        .assert()
        .success();

    // No sidecar must be written.
    assert!(
        !cfg.join("skim-permissions.json").exists(),
        "skim-permissions.json must NOT be written when stdin is not a TTY"
    );
    // settings.json must not gain a permissions.allow array.
    let settings_path = cfg.join("settings.json");
    if settings_path.exists() {
        let content: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
        let allow = content
            .get("permissions")
            .and_then(|p| p.get("allow"))
            .and_then(|a| a.as_array());
        let has_skim_entries = allow.is_some_and(|arr| {
            arr.iter()
                .any(|e| e.as_str().is_some_and(|s| s.starts_with("Bash(skim ")))
        });
        assert!(
            !has_skim_entries,
            "settings.json must not contain Bash(skim …) entries on non-TTY install"
        );
    }
}

#[test]
fn test_permissions_request_says_skim_writes_nothing_for_copilot() {
    let home = TempDir::new().unwrap();
    let cfg = agent_config_dir(&home, "COPILOT_CONFIG_DIR");
    let project = git_project_dir(&home);

    common::skim_sandboxed(home.path())
        .args([
            "init",
            "--agent",
            "copilot",
            "--permissions",
            "--no-guidance",
        ])
        .current_dir(&project)
        .assert()
        .success()
        .stdout(predicates::str::contains(
            "skim writes no permissions for Copilot CLI",
        ));

    assert!(
        !cfg.join("skim-permissions.json").exists(),
        "skim-permissions.json must NOT be written for Copilot on non-TTY"
    );
    assert!(
        !cfg.join("permissions-config.json").exists(),
        "permissions-config.json must NOT be written for Copilot on non-TTY"
    );
}

#[test]
fn init_and_uninstall_remove_recorded_copilot_entries_from_all_projects() {
    use serde_json::json;
    const OWNED: &str = "Bash(skim df:*)";
    const USER: &str = "Bash(skim wc:*)";
    for uninstall in [false, true] {
        let home = TempDir::new().unwrap();
        let cfg = agent_config_dir(&home, "COPILOT_CONFIG_DIR");
        let file = cfg.join("permissions-config.json");
        let record = cfg.join("skim-permissions.json");
        let original = json!({
            "/first": {"allow": [OWNED, USER], "deny": ["Bash(other:*)"]},
            "/second": {"allow": [OWNED]},
            "/third": {"allow": [USER]}
        })
        .to_string();
        std::fs::write(&file, &original).unwrap();
        write_older_seed_sidecar(&cfg, &[OWNED]);
        let init = |dry_run: bool| {
            let mut cmd = common::skim_sandboxed(home.path());
            cmd.args(["init", "--yes", "--no-wrappers"]);
            cmd.args(uninstall.then_some("--uninstall"));
            cmd.args(dry_run.then_some("--dry-run"));
            cmd.assert().success()
        };
        agent_config_dir(&home, "CLAUDE_CONFIG_DIR");
        init(true).stdout(predicates::str::contains("Would remove entries"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), original);
        assert!(record.is_file());

        init(false);
        let remaining: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(
            remaining,
            json!({
                "/first": {"allow": [USER], "deny": ["Bash(other:*)"]},
                "/second": {"allow": []},
                "/third": {"allow": [USER]}
            })
        );
        assert!(!record.exists());
        let backup = cfg.join("permissions-config.json.bak");
        assert_eq!(std::fs::read_to_string(backup).unwrap(), original);
    }
}

/// A record that skim cannot use gives a note. `skim init` succeeds, but an
/// uninstall fails, because the entries can still be there.
#[test]
fn a_copilot_record_that_skim_cannot_use_changes_nothing() {
    const CONFIG: &str = r#"{"/first":{"allow":["Bash(skim df:*)"]}}"#;
    for record in [
        "{broken",
        r#"{"version":2,"tier":"seed","entries":["Bash(skim df:*)"],"source_mirrors":{},"config_hash":""}"#,
        r#"{"version":1,"tier":"mirror","entries":["Bash(skim df:*)"],"source_mirrors":{},"config_hash":""}"#,
    ] {
        for uninstall in [false, true] {
            let home = TempDir::new().unwrap();
            let cfg = agent_config_dir(&home, "COPILOT_CONFIG_DIR");
            std::fs::write(cfg.join("permissions-config.json"), CONFIG).unwrap();
            std::fs::write(cfg.join("skim-permissions.json"), record).unwrap();

            common::skim_sandboxed(home.path())
                .args(["init", "--agent", "copilot", "--no-guidance", "--yes"])
                .args(uninstall.then_some("--uninstall"))
                .assert()
                .code(i32::from(uninstall))
                .stdout(predicates::str::contains("Nothing to uninstall").not())
                .stderr(predicates::str::contains("could not complete the cleanup"));

            let read = |name: &str| std::fs::read_to_string(cfg.join(name)).unwrap();
            assert_eq!(read("permissions-config.json"), CONFIG, "{record}");
            assert_eq!(read("skim-permissions.json"), record);
            assert!(!cfg.join("permissions-config.json.bak").exists());
        }
    }
}

#[cfg(unix)]
#[test]
fn the_copilot_cleanup_keeps_a_valid_link_and_edits_its_target() {
    const CONFIG: &str = r#"{"/first":{"allow":["Bash(skim df:*)","Bash(mine:*)"]}}"#;
    let home = TempDir::new().unwrap();
    let cfg = agent_config_dir(&home, "COPILOT_CONFIG_DIR");
    let target = home.path().join("my-permissions.json");
    let link = cfg.join("permissions-config.json");
    std::fs::write(&target, CONFIG).unwrap();
    std::os::unix::fs::symlink(&target, &link).unwrap();
    write_older_seed_sidecar(&cfg, &["Bash(skim df:*)"]);

    common::skim_sandboxed(home.path())
        .args(["init", "--agent", "copilot", "--no-guidance", "--yes"])
        .assert()
        .success();

    assert_eq!(std::fs::read_link(&link).unwrap(), target);
    let text = std::fs::read_to_string(&target).unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&text).unwrap(),
        serde_json::json!({"/first": {"allow": ["Bash(mine:*)"]}})
    );
    assert!(!cfg.join("skim-permissions.json").exists());
    let backup = std::fs::read_to_string(cfg.join("permissions-config.json.bak")).unwrap();
    assert_eq!(backup, CONFIG);
}

// ============================================================================
// --dry-run: must enumerate 6 entries for Claude, not write anything
// ============================================================================

/// `skim init --agent claude --permissions --dry-run` must:
/// - Exit 0.
/// - Print all 6 `Bash(skim <tool>:*)` entries, and no `rg` or `tree` entry (F1: dry-run bypasses consent).
/// - Write NO sidecar or any other file.
#[test]
fn test_permissions_dry_run_enumerates_6_claude_entries() {
    let home = TempDir::new().unwrap();
    let cfg = agent_config_dir(&home, "CLAUDE_CONFIG_DIR");

    let out = common::skim_sandboxed(home.path())
        .args(["init", "--agent", "claude", "--permissions", "--dry-run"])
        .output()
        .expect("skim must run");

    assert!(out.status.success(), "exit 0 on dry-run");

    // No sidecar written on dry-run.
    assert!(
        !cfg.join("skim-permissions.json").exists(),
        "dry-run must not write a sidecar"
    );
    // No settings.json written on dry-run (only the hook dry-run output appears).
    // (settings.json may be absent — the dry-run never writes it.)

    let stdout = String::from_utf8_lossy(&out.stdout);

    // Dry-run must mention all 6 Bash(skim <tool>:*) entries regardless of TTY.
    // Consent is not required to DISPLAY what would happen; the line annotates
    // that real-install consent would still be required.
    for tool in &["df", "diff", "du", "grep", "ls", "wc"] {
        let entry = format!("Bash(skim {tool}:*)");
        assert!(
            stdout.contains(&entry),
            "dry-run must enumerate '{entry}' in stdout, got:\n{stdout}"
        );
    }
    for entry in ["Bash(skim rg:*)", "Bash(skim tree:*)"] {
        assert!(
            !stdout.contains(entry),
            "dry-run must not offer '{entry}', got:\n{stdout}"
        );
    }

    // Sanity: the consent-annotation line must be present.
    assert!(
        stdout.contains("requires a terminal"),
        "dry-run must show that a terminal is required, got:\n{stdout}"
    );

    // Sanity: [dry-run] prefix present and no files written beyond temp dir.
    assert!(
        stdout.contains("[dry-run]"),
        "dry-run must produce [dry-run] output, got:\n{stdout}"
    );
}

// ============================================================================
// F2/F3 — explicit --permissions refused on non-TTY must print a loud notice
// ============================================================================

/// `echo "" | skim init --permissions --agent claude` (non-interactive stdin):
/// - Must exit 0 (no error).
/// - Must write NO sidecar.
/// - Must print a loud notice that --permissions was requested but not granted.
///
/// The notice must state (a) requested-but-not-granted, (b) non-interactive
/// cause, and (c) interactive re-run remedy.
#[test]
fn test_permissions_non_tty_explicit_request_prints_notice() {
    let home = TempDir::new().unwrap();
    let cfg = agent_config_dir(&home, "CLAUDE_CONFIG_DIR");

    let out = common::skim_sandboxed(home.path())
        .args(["init", "--agent", "claude", "--permissions"])
        .output()
        .expect("skim must run");

    // Must succeed.
    assert!(
        out.status.success(),
        "must exit 0 even when consent is refused"
    );

    // Must not write sidecar.
    assert!(
        !cfg.join("skim-permissions.json").exists(),
        "skim-permissions.json must NOT be written when non-TTY refuses consent"
    );

    let stdout = String::from_utf8_lossy(&out.stdout);

    // The notice must be on stdout so it appears in agent context.
    assert!(
        stdout.contains("--permissions was requested but not granted"),
        "stdout must mention '--permissions was requested but not granted', got:\n{stdout}"
    );
    assert!(
        stdout.contains("non-interactive"),
        "notice must mention non-interactive cause, got:\n{stdout}"
    );
    assert!(
        stdout.contains("Run skim init --permissions at a terminal"),
        "notice must mention interactive re-run remedy, got:\n{stdout}"
    );
}

/// `echo "" | skim init --permissions --agent claude --yes` (non-interactive + --yes):
/// Same as above — --yes cannot bypass consent.
#[test]
fn test_permissions_non_tty_yes_flag_prints_notice() {
    let home = TempDir::new().unwrap();
    let cfg = agent_config_dir(&home, "CLAUDE_CONFIG_DIR");

    let out = common::skim_sandboxed(home.path())
        .args(["init", "--agent", "claude", "--permissions", "--yes"])
        .output()
        .expect("skim must run");

    // Must succeed.
    assert!(
        out.status.success(),
        "must exit 0 even when consent is refused"
    );

    // Must not write sidecar.
    assert!(
        !cfg.join("skim-permissions.json").exists(),
        "skim-permissions.json must NOT be written when --yes refuses consent non-interactively"
    );

    let stdout = String::from_utf8_lossy(&out.stdout);

    // Same notice must appear — --yes is never sufficient to grant permissions.
    assert!(
        stdout.contains("--permissions was requested but not granted"),
        "stdout must mention '--permissions was requested but not granted', got:\n{stdout}"
    );
    assert!(
        stdout.contains("non-interactive"),
        "notice must mention non-interactive cause, got:\n{stdout}"
    );
    assert!(
        stdout.contains("Run skim init --permissions at a terminal"),
        "notice must mention interactive re-run remedy, got:\n{stdout}"
    );
}

// ============================================================================
// --no-permissions: explicit opt-out
// ============================================================================

#[test]
fn test_no_permissions_flag_skips_seeding() {
    let home = TempDir::new().unwrap();
    let cfg = agent_config_dir(&home, "CLAUDE_CONFIG_DIR");

    common::skim_sandboxed(home.path())
        .args(["init", "--agent", "claude", "--no-permissions"])
        .assert()
        .success();

    assert!(
        !cfg.join("skim-permissions.json").exists(),
        "--no-permissions must not write a sidecar"
    );
}

// ============================================================================
// --permissions + --project: must conflict
// ============================================================================

#[test]
fn test_permissions_and_project_flags_conflict() {
    // No agent config directory: the conflict is rejected while parsing flags,
    // before anything is written, so there is nothing to assert about a
    // directory.  The sandbox stays because it is what contains the damage if
    // that rejection ever regresses — the install would otherwise proceed.
    let home = TempDir::new().unwrap();

    common::skim_sandboxed(home.path())
        .args(["init", "--agent", "claude", "--permissions", "--project"])
        .assert()
        .failure()
        .stderr(
            predicates::str::contains("--permissions").and(predicates::str::contains("--project")),
        );
}

// ============================================================================
// Boundary contract: READ_ONLY_SUBCOMMANDS must not appear in rewrite/dispatch
// ============================================================================

/// `READ_ONLY_SUBCOMMANDS` is an install-time-only registry.
///
/// It must NEVER be imported or referenced from the rewrite or dispatch
/// paths — doing so would make runtime behavior depend on the install-time
/// tool list, which must remain independent.
///
/// If this test fails: a new import of `READ_ONLY_SUBCOMMANDS` was added to
/// a rewrite or dispatch source file. Move the logic to `cmd/permissions/` or
/// `cmd/init/` instead.
#[test]
fn contract_read_only_subcommands_absent_from_rewrite_dispatch() {
    let rewrite_sources = [
        include_str!("../src/cmd/rewrite/mod.rs"),
        include_str!("../src/cmd/rewrite/rules.rs"),
        include_str!("../src/cmd/rewrite/hook.rs"),
        include_str!("../src/cmd/rewrite/handlers.rs"),
        include_str!("../src/cmd/rewrite/engine.rs"),
        include_str!("../src/cmd/rewrite/compound.rs"),
        include_str!("../src/cmd/rewrite/types.rs"),
        include_str!("../src/cmd/dispatch.rs"),
    ];
    let file_names = [
        "cmd/rewrite/mod.rs",
        "cmd/rewrite/rules.rs",
        "cmd/rewrite/hook.rs",
        "cmd/rewrite/handlers.rs",
        // engine.rs holds `try_rewrite` (the PF-004 rewrite-engine surface) and
        // compound.rs holds `try_rewrite_compound` — the two central text-transform
        // entry points the install-time-only registry must never leak into.
        "cmd/rewrite/engine.rs",
        "cmd/rewrite/compound.rs",
        "cmd/rewrite/types.rs",
        "cmd/dispatch.rs",
    ];
    for (src, name) in rewrite_sources.iter().zip(file_names.iter()) {
        assert!(
            !src.contains("READ_ONLY_SUBCOMMANDS"),
            "`READ_ONLY_SUBCOMMANDS` must not appear in `{name}` \
             (install-time registry; forbidden in rewrite/dispatch paths). \
             Move the logic to cmd/permissions/ or cmd/init/ instead."
        );
    }
}

// ============================================================================
// Codex exclusion from auto-detect permissions fan-out
// ============================================================================

// ============================================================================
// Mirror tier: empty mirror proposals must not prompt and must print a notice
// ============================================================================

/// A mirror install on a pipe adds nothing and explains why.
#[test]
fn test_permissions_mirror_empty_proposals_no_prompt_no_write() {
    let home = TempDir::new().unwrap();
    // Empty dir — no allow-list entries to mirror.
    let cfg = agent_config_dir(&home, "CLAUDE_CONFIG_DIR");

    let out = common::skim_sandboxed(home.path())
        .args([
            "init",
            "--agent",
            "claude",
            "--permissions",
            "--permissions-tier",
            "mirror",
        ])
        .output()
        .expect("skim must run");

    assert!(
        out.status.success(),
        "must exit 0 when no entries to mirror"
    );

    // (b) No sidecar must be written.
    assert!(
        !cfg.join("skim-permissions.json").exists(),
        "skim-permissions.json must NOT be written when mirror proposals are empty"
    );

    // (b) No permissions entries in settings.json.
    let settings_path = cfg.join("settings.json");
    if settings_path.exists() {
        let content: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
        let has_skim = content
            .get("permissions")
            .and_then(|p| p.get("allow"))
            .and_then(|a| a.as_array())
            .is_some_and(|arr| {
                arr.iter()
                    .any(|e| e.as_str().is_some_and(|s| s.starts_with("Bash(skim ")))
            });
        assert!(
            !has_skim,
            "settings.json must not contain Bash(skim \u{2026}) entries on empty mirror"
        );
    }

    let stdout = String::from_utf8_lossy(&out.stdout);

    // A pipe must never reach the mirror writer, even when it would add nothing.
    assert!(
        stdout.contains("--permissions was requested but not granted: non-interactive"),
        "must explain why permission setup was refused, got:\n{stdout}"
    );
    assert!(!stdout.contains("Proceed?"), "{stdout}");
}

/// In auto-detect mode (`skim init --permissions` without `--agent`), Codex CLI
/// must be excluded from the permissions fan-out even when Codex is detected.
///
/// This is verified at the unit-test level in `install.rs::test_codex_excluded_from_auto_detect_permissions_fan_out`.
/// This integration test verifies that auto-detect with a Codex override exits
/// successfully (it silently excludes Codex, not an error).
#[test]
fn test_permissions_auto_detect_with_codex_override_succeeds() {
    let home = TempDir::new().unwrap();
    let cfg = agent_config_dir(&home, "CODEX_CONFIG_DIR");

    // Run with --permissions and only the Codex config directory created, so
    // Codex is the one agent that is "detected".  It must then be silently
    // excluded from the permissions fan-out.
    //
    // This is the site with the largest blast radius in the file and the reason
    // the sandbox is not optional here: with no `--agent`, the install fans out
    // over every agent auto-detect returns.  `detect_installed_agents` restricts
    // that fan-out to overridden directories that EXIST, and the sandbox points
    // every one of those overrides inside this TempDir — so the detected set is
    // {Codex} by construction, rather than whatever the machine running the
    // suite happens to have installed.
    common::skim_sandboxed(home.path())
        .args(["init", "--permissions", "--no-guidance"])
        .assert()
        .success();

    // No permissions sidecar must be written (Codex excluded + non-TTY consent).
    assert!(
        !cfg.join("skim-permissions.json").exists(),
        "skim-permissions.json must not be written for Codex in auto-detect mode"
    );
}

// ============================================================================
// Entries that skim no longer seeds: a re-run removes them, with no prompt
// ============================================================================

/// The Claude Code state that an older skim left after a seed run: `allow` in
/// `settings.json`, and a seed-tier sidecar that records `recorded`.
fn write_older_claude_seed(cfg: &std::path::Path, allow: &[&str], recorded: &[&str]) {
    let settings = serde_json::json!({ "permissions": { "allow": allow } });
    std::fs::write(
        cfg.join("settings.json"),
        serde_json::to_string_pretty(&settings).unwrap(),
    )
    .unwrap();
    write_older_seed_sidecar(cfg, recorded);
}

/// The seed-tier sidecar that an older skim wrote in `dir` after it seeded
/// `recorded`.
fn write_older_seed_sidecar(dir: &std::path::Path, recorded: &[&str]) {
    let sidecar = serde_json::json!({
        "version": 1,
        "tier": "seed",
        "entries": recorded,
        "source_mirrors": {},
        "config_hash": "written-by-an-older-skim",
    });
    std::fs::write(
        dir.join("skim-permissions.json"),
        serde_json::to_string_pretty(&sidecar).unwrap(),
    )
    .unwrap();
}

/// The strings in `permissions.allow` of the Claude Code `settings.json`.
fn claude_allow(cfg: &std::path::Path) -> Vec<String> {
    let settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(cfg.join("settings.json")).unwrap()).unwrap();
    settings["permissions"]["allow"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// The entries the sidecar records.
fn sidecar_entries(cfg: &std::path::Path) -> Vec<String> {
    let sidecar: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(cfg.join("skim-permissions.json")).unwrap())
            .unwrap();
    sidecar["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str().map(str::to_string))
        .collect()
}

/// The 8 entries an older skim seeded for Claude Code, in seed order.
const OLDER_CLAUDE_SEED: &[&str] = &[
    "Bash(skim df:*)",
    "Bash(skim diff:*)",
    "Bash(skim du:*)",
    "Bash(skim grep:*)",
    "Bash(skim ls:*)",
    "Bash(skim rg:*)",
    "Bash(skim tree:*)",
    "Bash(skim wc:*)",
];

/// A plain `skim init` (no permissions flag, no terminal) removes an entry
/// that an older skim seeded and that skim no longer seeds. It prints one
/// line for the removal, and every other entry stays.
#[test]
fn test_rerun_removes_entry_skim_no_longer_seeds() {
    let home = TempDir::new().unwrap();
    let cfg = agent_config_dir(&home, "CLAUDE_CONFIG_DIR");
    write_older_claude_seed(
        &cfg,
        &["Bash(skim df:*)", "Bash(skim rg:*)", "Bash(git status:*)"],
        &["Bash(skim df:*)", "Bash(skim rg:*)"],
    );

    let out = common::skim_sandboxed(home.path())
        .args(["init", "--agent", "claude", "--no-guidance"])
        .output()
        .expect("skim must run");

    assert!(out.status.success(), "the re-run must exit 0");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("removed 1 entry that skim no longer seeds: Bash(skim rg:*)"),
        "stdout must report the removal, got:\n{stdout}"
    );
    assert_eq!(
        stdout.matches("that skim no longer seeds").count(),
        1,
        "the removal must be reported on exactly one line, got:\n{stdout}"
    );
    assert_eq!(
        claude_allow(&cfg),
        vec!["Bash(skim df:*)", "Bash(git status:*)"],
        "the entry must be gone and every other entry must stay"
    );
    assert_eq!(
        sidecar_entries(&cfg),
        vec!["Bash(skim df:*)"],
        "the sidecar must keep only the entries that skim still seeds"
    );
}

/// An explicit `--permissions` with no terminal adds nothing (no consent),
/// but still removes the entries that skim no longer seeds.
#[test]
fn test_rerun_removes_entries_without_a_terminal() {
    let home = TempDir::new().unwrap();
    let cfg = agent_config_dir(&home, "CLAUDE_CONFIG_DIR");
    write_older_claude_seed(&cfg, OLDER_CLAUDE_SEED, OLDER_CLAUDE_SEED);

    let out = common::skim_sandboxed(home.path())
        .args([
            "init",
            "--agent",
            "claude",
            "--permissions",
            "--no-guidance",
        ])
        .output()
        .expect("skim must run");

    assert!(out.status.success(), "the re-run must exit 0");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(
            "removed 2 entries that skim no longer seeds: Bash(skim rg:*), Bash(skim tree:*)"
        ),
        "stdout must report the removal, got:\n{stdout}"
    );
    assert!(
        stdout.contains("--permissions was requested but not granted"),
        "consent must still be refused with no terminal, got:\n{stdout}"
    );
    let left: Vec<&str> = OLDER_CLAUDE_SEED
        .iter()
        .copied()
        .filter(|e| !e.contains(" rg:") && !e.contains(" tree:"))
        .collect();
    assert_eq!(claude_allow(&cfg), left, "only rg and tree must be removed");
    assert_eq!(sidecar_entries(&cfg), left);
}

/// The explicit opt-out `--no-permissions` adds nothing, but the entries
/// that skim no longer seeds are still removed.
#[test]
fn test_rerun_with_no_permissions_still_removes_entry_skim_no_longer_seeds() {
    let home = TempDir::new().unwrap();
    let cfg = agent_config_dir(&home, "CLAUDE_CONFIG_DIR");
    write_older_claude_seed(
        &cfg,
        &["Bash(skim df:*)", "Bash(skim tree:*)"],
        &["Bash(skim df:*)", "Bash(skim tree:*)"],
    );

    let out = common::skim_sandboxed(home.path())
        .args([
            "init",
            "--agent",
            "claude",
            "--no-permissions",
            "--no-guidance",
        ])
        .output()
        .expect("skim must run");

    assert!(out.status.success(), "the re-run must exit 0");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("removed 1 entry that skim no longer seeds: Bash(skim tree:*)"),
        "stdout must report the removal, got:\n{stdout}"
    );
    assert_eq!(claude_allow(&cfg), vec!["Bash(skim df:*)"]);
}

/// With no sidecar, skim has no record of the entry, so it stays and no
/// removal is reported.
#[test]
fn test_rerun_keeps_entry_that_skim_did_not_record() {
    let home = TempDir::new().unwrap();
    let cfg = agent_config_dir(&home, "CLAUDE_CONFIG_DIR");
    write_older_claude_seed(&cfg, &["Bash(skim rg:*)"], &[]);
    std::fs::remove_file(cfg.join("skim-permissions.json")).unwrap();

    let out = common::skim_sandboxed(home.path())
        .args(["init", "--agent", "claude", "--no-guidance"])
        .output()
        .expect("skim must run");

    assert!(out.status.success(), "the re-run must exit 0");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains("no longer seeds"),
        "nothing may be reported as removed, got:\n{stdout}"
    );
    assert_eq!(claude_allow(&cfg), vec!["Bash(skim rg:*)"]);
}

/// `--dry-run` shows the planned removal on one line and changes no file.
#[test]
fn test_dry_run_shows_planned_removal_and_writes_nothing() {
    let home = TempDir::new().unwrap();
    let cfg = agent_config_dir(&home, "CLAUDE_CONFIG_DIR");
    write_older_claude_seed(&cfg, OLDER_CLAUDE_SEED, OLDER_CLAUDE_SEED);
    let settings_before = std::fs::read(cfg.join("settings.json")).unwrap();
    let sidecar_before = std::fs::read(cfg.join("skim-permissions.json")).unwrap();

    let out = common::skim_sandboxed(home.path())
        .args(["init", "--agent", "claude", "--dry-run", "--no-guidance"])
        .output()
        .expect("skim must run");

    assert!(out.status.success(), "dry-run must exit 0");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(
            "[dry-run] Would remove entries that skim no longer seeds: \
             Bash(skim rg:*), Bash(skim tree:*)"
        ),
        "dry-run must show the planned removal, got:\n{stdout}"
    );
    assert_eq!(
        stdout.matches("no longer seeds").count(),
        1,
        "the planned removal must be shown on exactly one line, got:\n{stdout}"
    );
    assert!(
        !stdout.contains("Would seed"),
        "once the planned removal is done every entry is in place, so the real run \
         seeds nothing and the dry-run must not show a seed step, got:\n{stdout}"
    );
    assert_eq!(
        std::fs::read(cfg.join("settings.json")).unwrap(),
        settings_before,
        "dry-run must not change settings.json"
    );
    assert_eq!(
        std::fs::read(cfg.join("skim-permissions.json")).unwrap(),
        sidecar_before,
        "dry-run must not change the sidecar"
    );
}

/// On an install that is otherwise current, a re-run still removes the
/// entries that skim no longer seeds and still reports the install as up to
/// date: the removal runs before the up-to-date check.
#[test]
fn test_rerun_on_current_install_reports_only_removed_entries() {
    let home = TempDir::new().unwrap();
    let cfg = agent_config_dir(&home, "CLAUDE_CONFIG_DIR");
    let init = || {
        common::skim_sandboxed(home.path())
            .args(["init", "--agent", "claude", "--no-guidance"])
            .output()
            .expect("skim must run")
    };
    assert!(init().status.success(), "the first install must exit 0");
    // An older skim seeded its entries into the installed settings.json.
    let settings_path = cfg.join("settings.json");
    let mut settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&settings_path).unwrap()).unwrap();
    settings["permissions"] = serde_json::json!({ "allow": OLDER_CLAUDE_SEED });
    std::fs::write(
        &settings_path,
        serde_json::to_string_pretty(&settings).unwrap(),
    )
    .unwrap();
    write_older_seed_sidecar(&cfg, OLDER_CLAUDE_SEED);

    let out = init();

    assert!(out.status.success(), "the re-run must exit 0");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(
            "removed 2 entries that skim no longer seeds: Bash(skim rg:*), Bash(skim tree:*)"
        ),
        "stdout must report the removal, got:\n{stdout}"
    );
    assert!(
        stdout
            .lines()
            .any(|line| line.contains("Claude Code: removed 2 entries") && !line.contains(";")),
        "the agent line must report only the removed entries, got:\n{stdout}"
    );
    let left: Vec<&str> = OLDER_CLAUDE_SEED
        .iter()
        .copied()
        .filter(|e| !e.contains(" rg:") && !e.contains(" tree:"))
        .collect();
    assert_eq!(claude_allow(&cfg), left, "only rg and tree must be removed");
}

#[cfg(unix)]
#[test]
fn copilot_keeps_the_record_if_the_config_link_has_no_separate_file() {
    for target in ["missing.json", "skim-permissions.json"] {
        let home = TempDir::new().unwrap();
        let dir = agent_config_dir(&home, "COPILOT_CONFIG_DIR");
        write_older_seed_sidecar(&dir, &["Bash(skim df:*)"]);
        let record = dir.join("skim-permissions.json");
        let original = std::fs::read(&record).unwrap();
        let link = dir.join("permissions-config.json");
        std::os::unix::fs::symlink(dir.join(target), &link).unwrap();
        common::skim_sandboxed(home.path())
            .args(["init", "--agent", "copilot", "--no-guidance", "--yes"])
            .assert()
            .success()
            .stderr(predicates::str::contains("could not complete the cleanup"));
        assert_eq!(std::fs::read(&record).unwrap(), original);
        assert!(link.is_symlink());
    }
}

#[cfg(unix)]
#[test]
fn copilot_keeps_the_record_if_the_project_file_is_outside_the_project() {
    let home = TempDir::new().unwrap();
    agent_config_dir(&home, "COPILOT_CONFIG_DIR");
    let project = git_project_dir(&home);
    let config = project.join(".github");
    std::fs::create_dir_all(&config).unwrap();
    let outside = home.path().join("outside.json");
    let original = r#"{"/first":{"allow":["Bash(skim df:*)"]}}"#;
    std::fs::write(&outside, original).unwrap();
    let link = config.join("permissions-config.json");
    std::os::unix::fs::symlink(&outside, &link).unwrap();
    write_older_seed_sidecar(&config, &["Bash(skim df:*)"]);
    common::skim_sandboxed(home.path())
        .args(["init", "--agent", "copilot", "--no-guidance", "--yes"])
        .current_dir(&project)
        .assert()
        .success()
        .stderr(predicates::str::contains("permissions-config.json"));
    assert_eq!(std::fs::read_to_string(outside).unwrap(), original);
    assert!(config.join("skim-permissions.json").is_file());
    assert!(link.is_symlink());
}

/// When the removal of the entries that skim no longer seeds cannot read the
/// config file, the install still completes. One stderr line names the agent
/// and the file. Skim keeps the file and its record.
#[test]
fn test_install_completes_when_removal_cannot_read_the_config() {
    let home = TempDir::new().unwrap();
    let cfg = agent_config_dir(&home, "COPILOT_CONFIG_DIR");
    let project = git_project_dir(&home);
    let config = cfg.join("permissions-config.json");
    std::fs::write(&config, b"{ not json").unwrap();
    write_older_seed_sidecar(&cfg, &["Bash(skim df:*)", "Bash(skim rg:*)"]);

    let out = common::skim_sandboxed(home.path())
        .args(["init", "--agent", "copilot", "--no-guidance"])
        .current_dir(&project)
        .output()
        .expect("skim must run");

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "the install must exit 0, stderr:\n{stderr}"
    );
    let notices: Vec<&str> = stderr
        .lines()
        .filter(|l| l.contains("could not complete the cleanup"))
        .collect();
    assert_eq!(notices.len(), 1, "one stderr line, got:\n{stderr}");
    assert!(
        notices[0].contains("GitHub Copilot CLI") && notices[0].contains("permissions-config.json"),
        "the line must name the agent and the file, got: {}",
        notices[0]
    );
    assert_eq!(
        std::fs::read(&config).unwrap(),
        b"{ not json",
        "the file must not change"
    );
    assert!(cfg.join("skim-permissions.json").is_file());
}

/// An entry with a control character is shown with that character escaped,
/// on the planned-removal line of a dry-run and on the removal line.
#[test]
fn test_removal_lines_show_control_characters_escaped() {
    let home = TempDir::new().unwrap();
    let cfg = agent_config_dir(&home, "CLAUDE_CONFIG_DIR");
    let entry = "Bash(skim rg\u{1b}[2J:*)";
    write_older_claude_seed(
        &cfg,
        &["Bash(skim df:*)", entry],
        &["Bash(skim df:*)", entry],
    );
    let listed = |extra: &[&str]| {
        let out = common::skim_sandboxed(home.path())
            .args(["init", "--agent", "claude", "--no-guidance"])
            .args(extra)
            .output()
            .expect("skim must run");
        assert!(out.status.success(), "skim init must exit 0");
        let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
        stdout
            .split_once("no longer seeds: ")
            .and_then(|(_, rest)| rest.lines().next())
            .and_then(|line| line.split(';').next())
            .map(str::to_string)
            .unwrap_or_else(|| panic!("no removal section, got:\n{stdout}"))
    };

    assert_eq!(listed(&["--dry-run"]), r"Bash(skim rg\u{1b}[2J:*)");
    assert_eq!(listed(&[]), r"Bash(skim rg\u{1b}[2J:*)");
    assert_eq!(claude_allow(&cfg), vec!["Bash(skim df:*)"]);
}
