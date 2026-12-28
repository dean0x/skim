//! Global agent detection and setup with isolated homes.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use sha2::{Digest, Sha256};
use tempfile::TempDir;

mod common;

#[test]
fn a_codex_override_does_not_hide_other_installed_agents() {
    let home = TempDir::new().unwrap();
    let codex = home.path().join("custom-codex");
    fs::create_dir_all(&codex).unwrap();
    fs::create_dir_all(home.path().join(".claude")).unwrap();

    common::skim_sandboxed(home.path())
        .env_remove("CLAUDE_CONFIG_DIR")
        .env("CODEX_HOME", &codex)
        .arg("init")
        .assert()
        .success();

    assert!(codex.join("AGENTS.md").is_file());
    assert!(home.path().join(".claude/CLAUDE.md").is_file());
}

fn guide_in_override(agent: &str, var: &str, file: &str) {
    let home = TempDir::new().unwrap();
    let custom = home.path().join("custom");
    fs::create_dir_all(custom.join(file).parent().unwrap()).unwrap();

    common::skim_sandboxed(home.path())
        .env(var, &custom)
        .args(["init", "--agent", agent])
        .assert()
        .success();

    assert!(custom.join(file).is_file(), "{agent}: missing {file}");
}

#[test]
fn gemini_home_is_the_parent_of_its_config_folder() {
    guide_in_override("gemini", "GEMINI_CLI_HOME", ".gemini/GEMINI.md");
}

#[test]
fn copilot_home_is_its_config_folder() {
    guide_in_override("copilot", "COPILOT_HOME", "copilot-instructions.md");
}

#[test]
fn crush_global_config_is_its_config_folder() {
    guide_in_override("crush", "CRUSH_GLOBAL_CONFIG", "CRUSH.md");
}

#[test]
fn copilot_detects_its_home_folder_without_a_github_folder() {
    let home = TempDir::new().unwrap();
    let copilot = home.path().join(".copilot");
    fs::create_dir_all(&copilot).unwrap();

    common::skim_sandboxed(home.path())
        .env_remove("COPILOT_HOME")
        .arg("init")
        .assert()
        .success();

    assert!(copilot.join("copilot-instructions.md").is_file());
    assert!(!home.path().join(".github").exists());
}

#[test]
fn explicit_agent_can_create_its_folder_if_the_program_is_on_path() {
    let home = TempDir::new().unwrap();
    let bin = home.path().join("bin");
    fs::create_dir_all(&bin).unwrap();
    // Any attempt to run the fixture fails. A path lookup does not run it.
    let executable = bin.join("copilot");
    fs::write(&executable, "not a program").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let run = |args: &[&str]| {
        common::skim_sandboxed(home.path())
            .env("PATH", &bin)
            .args(args)
            .output()
            .unwrap()
    };

    assert!(!run(&["init"]).status.success());
    let output = run(&["init", "--agent", "copilot"]);
    assert!(output.status.success(), "{output:?}");
    assert!(
        home.path()
            .join(".copilot/copilot-instructions.md")
            .is_file()
    );
}

#[test]
fn relative_agent_home_variables_are_refused_by_name() {
    let home = TempDir::new().unwrap();
    for (agent, var) in [
        ("codex", "CODEX_HOME"),
        ("gemini", "GEMINI_CLI_HOME"),
        ("copilot", "COPILOT_HOME"),
        ("crush", "CRUSH_GLOBAL_CONFIG"),
    ] {
        common::skim_sandboxed(home.path())
            .env(var, Path::new("relative"))
            .args(["init", "--agent", agent])
            .assert()
            .failure()
            .stderr(predicates::str::contains(var));
    }
}

#[test]
fn cursor_uses_home_rules_even_with_a_separate_cli_config() {
    let home = TempDir::new().unwrap();
    let custom = home.path().join("custom");
    fs::create_dir_all(&custom).unwrap();
    fs::create_dir_all(home.path().join(".local/share/cursor-agent")).unwrap();
    common::skim_sandboxed(home.path())
        .env("CURSOR_CONFIG_DIR", &custom)
        .arg("init")
        .assert()
        .success();

    let guide = fs::read_to_string(home.path().join(".cursor/rules/skim.mdc")).unwrap();
    assert!(guide.contains("alwaysApply: true"));
    assert!(!custom.join("rules").exists());
}

#[test]
fn crush_detects_its_data_folder_and_respects_xdg_config_home() {
    let home = TempDir::new().unwrap();
    let xdg = home.path().join("xdg");
    fs::create_dir_all(home.path().join(".local/share/crush")).unwrap();
    common::skim_sandboxed(home.path())
        .env_remove("CRUSH_GLOBAL_CONFIG")
        .env("XDG_CONFIG_HOME", &xdg)
        .arg("init")
        .assert()
        .success();
    assert!(xdg.join("crush/CRUSH.md").is_file());
}

#[test]
fn guidance_only_agents_use_their_resolved_folders() {
    let home = TempDir::new().unwrap();
    let kiro = home.path().join("kiro");
    let cline = home.path().join("cline");
    for folder in [&kiro, &cline, &home.path().join(".config/devin")] {
        fs::create_dir_all(folder).unwrap();
    }
    common::skim_sandboxed(home.path())
        .env("KIRO_HOME", &kiro)
        .env("CLINE_DIR", &cline)
        .arg("init")
        .assert()
        .success();
    assert!(kiro.join("steering/skim.md").is_file());
    assert!(cline.join("rules/skim.md").is_file());
    assert!(home.path().join(".devin/rules/skim.md").is_file());
}

#[test]
fn codex_has_no_hook_and_names_the_override_without_changing_it() {
    let home = TempDir::new().unwrap();
    let codex = home.path().join(".codex");
    fs::create_dir_all(&codex).unwrap();
    let overridden = codex.join("AGENTS.override.md");
    fs::write(&overridden, "user override\n").unwrap();
    for args in [&["init", "--agent", "codex"][..], &["doctor"][..]] {
        let output = common::skim_sandboxed(home.path())
            .env("PATH", common::hermetic_path())
            .args(args)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{output:?}");
        assert_eq!(
            stdout.matches("Codex does not read AGENTS.md").count(),
            1,
            "{stdout}"
        );
        assert!(!stdout.contains("hook added"), "{stdout}");
        assert!(!stdout.contains("codex  (not installed)"), "{stdout}");
    }
    assert_eq!(fs::read_to_string(overridden).unwrap(), "user override\n");
    assert!(!codex.join("settings.json").exists());
    assert!(!codex.join("hooks").exists());
}

#[test]
fn guidance_for_hookless_agents_names_explicit_tool_commands() {
    let home = TempDir::new().unwrap();
    fs::create_dir_all(home.path().join(".copilot")).unwrap();
    common::skim_sandboxed(home.path())
        .args(["init", "--agent", "copilot"])
        .assert()
        .success();
    let text = fs::read_to_string(home.path().join(".copilot/copilot-instructions.md")).unwrap();
    for term in [
        "skim cargo test",
        "skim pytest",
        "skim tsc --via-npx",
        "skim eslint --via-npx",
        "SKIM_PASSTHROUGH=1",
        "Never use `skim <tool>`",
    ] {
        assert!(text.contains(term), "missing {term}");
    }
}

#[test]
fn old_crush_guidance_is_reported_and_removed_without_user_text_loss() {
    for uninstall in [false, true] {
        let home = TempDir::new().unwrap();
        let old = home.path().join(".crush/AGENTS.md");
        fs::create_dir_all(old.parent().unwrap()).unwrap();
        fs::create_dir_all(home.path().join(".config/crush")).unwrap();
        fs::write(
            &old,
            "my rule\n\n<!-- skim-start v3.0.0 -->\nold guide\n<!-- skim-end -->\n",
        )
        .unwrap();
        common::skim_sandboxed(home.path())
            .arg("doctor")
            .assert()
            .stdout(predicates::str::contains("old Crush guidance"));
        let args = if uninstall {
            vec!["init", "--uninstall", "--yes"]
        } else {
            vec!["init"]
        };
        common::skim_sandboxed(home.path())
            .env("PATH", common::hermetic_path())
            .args(args)
            .assert()
            .success();
        let text = fs::read_to_string(old).unwrap();
        assert!(text.contains("my rule"));
        assert!(!text.contains("skim-start"));
    }
}

#[test]
fn retired_codex_hook_in_the_default_folder_is_removed_after_a_move() {
    for uninstall in [false, true] {
        let home = TempDir::new().unwrap();
        let codex = home.path().join(".codex");
        let custom = home.path().join("custom-codex");
        fs::create_dir_all(&custom).unwrap();
        let script = codex.join("hooks/skim-rewrite.sh");
        fs::create_dir_all(script.parent().unwrap()).unwrap();
        let contents = "#!/bin/sh\n# skim-hook v3.0.0\n";
        fs::write(&script, contents).unwrap();
        let record = codex.join("hooks/skim-codex.sha256");
        let hash = Sha256::digest(contents);
        fs::write(&record, format!("sha256:{hash:x}  skim-rewrite.sh\n")).unwrap();
        let settings = codex.join("settings.json");
        let user_hook = serde_json::json!({"command": "user-hook", "type": "command"});
        fs::write(&settings, serde_json::json!({"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [user_hook.clone(), {"command": script, "type": "command"}]}]}, "keep": true}).to_string()).unwrap();
        let run = |args: &[&str]| {
            common::skim_sandboxed(home.path())
                .env("PATH", common::hermetic_path())
                .env("CODEX_HOME", &custom)
                .args(args)
                .assert()
        };
        run(&["doctor"])
            .code(1)
            .stdout(predicates::str::contains("codex  old hook entry"));
        let args = if uninstall {
            vec!["init", "--uninstall", "--yes"]
        } else {
            vec!["init"]
        };
        run(&args).success();
        assert!(!script.exists());
        assert!(!record.exists());
        let remaining: serde_json::Value =
            serde_json::from_slice(&fs::read(settings).unwrap()).unwrap();
        assert_eq!(
            remaining,
            serde_json::json!({"hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [user_hook]}]}, "keep": true})
        );
        assert!(!custom.join("settings.json").exists());
    }
}
