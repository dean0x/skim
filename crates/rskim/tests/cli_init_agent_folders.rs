//! Global agent detection and setup with isolated homes.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Output;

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
        .success()
        .stdout(predicates::str::contains("skim init --agent cursor --project").count(1));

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

const USER_GUIDE: &str = "my rule\n\n<!-- skim-start v3.0.0 -->\nold guide\n<!-- skim-end -->\n";

/// A sandbox home with the project folder `proj`, where each command runs.
struct Sandbox {
    home: TempDir,
}

impl Sandbox {
    fn new() -> Self {
        let home = TempDir::new().unwrap();
        fs::create_dir_all(home.path().join("proj")).unwrap();
        Self { home }
    }

    fn path(&self, file: &str) -> PathBuf {
        self.home.path().join(file)
    }

    fn mkdir(&self, folder: &str) {
        fs::create_dir_all(self.path(folder)).unwrap();
    }

    fn write(&self, file: &str, text: &str) {
        fs::create_dir_all(self.path(file).parent().unwrap()).unwrap();
        fs::write(self.path(file), text).unwrap();
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.path(file)).unwrap()
    }

    /// `skim` with `args` and the variables `vars`, each a folder in the home.
    fn run(&self, vars: &[(&str, &str)], args: &[&str]) -> Output {
        let mut command = common::skim_sandboxed(self.home.path());
        command
            .current_dir(self.path("proj"))
            .env("PATH", common::hermetic_path())
            .args(args);
        for (name, folder) in vars {
            command.env(name, self.path(folder));
        }
        command.output().unwrap()
    }

    fn succeeds(&self, vars: &[(&str, &str)], args: &[&str]) -> String {
        let output = self.run(vars, args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    /// Each file and link below the home folder, with its bytes. The cache of
    /// skim is not a part of a setup.
    fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut files = BTreeMap::new();
        let mut folders = vec![self.home.path().to_path_buf()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.ends_with(".cache") {
                    continue;
                }
                let kind = fs::symlink_metadata(&path).unwrap().file_type();
                if kind.is_dir() {
                    files.insert(path.clone(), Vec::new());
                    folders.push(path);
                } else {
                    let bytes = fs::read(&path).unwrap_or_default();
                    files.insert(path, bytes);
                }
            }
        }
        files
    }

    /// The allow rules and record that skim wrote for Codex in `folder`.
    fn write_codex_rules(&self, folder: &str) {
        let rules = "allow(\"Bash\", \"skim df\")\n";
        self.write(&format!("{folder}/rules/skim.rules"), rules);
        self.write_record(folder, "df", &format!("{:x}", Sha256::digest(rules)));
    }

    fn write_record(&self, folder: &str, entry: &str, hash: &str) {
        let record = serde_json::json!({
            "version": 1, "tier": "seed", "entries": [entry],
            "source_mirrors": {}, "config_hash": hash,
        });
        self.write(
            &format!("{folder}/skim-permissions.json"),
            &record.to_string(),
        );
    }

    /// The old hook entry, script and record of Codex in `.codex`.
    fn write_codex_hook(&self) {
        let script = self.path(".codex/hooks/skim-rewrite.sh");
        let contents = "#!/bin/sh\n# skim-hook v3.0.0\n";
        self.write(".codex/hooks/skim-rewrite.sh", contents);
        let hash = Sha256::digest(contents);
        self.write(
            ".codex/hooks/skim-codex.sha256",
            &format!("sha256:{hash:x}  skim-rewrite.sh\n"),
        );
        let settings = serde_json::json!({"hooks": {"PreToolUse": [
            {"matcher": "Bash", "hooks": [{"command": script, "type": "command"}]}
        ]}});
        self.write(".codex/settings.json", &settings.to_string());
    }
}

#[test]
fn a_second_init_after_the_codex_repair_changes_no_file() {
    let sandbox = Sandbox::new();
    sandbox.write_codex_hook();
    sandbox.succeeds(&[], &["init"]);
    assert!(!sandbox.path(".codex/hooks/skim-rewrite.sh").exists());

    let before = sandbox.files();
    sandbox.succeeds(&[], &["init"]);
    assert!(sandbox.files() == before, "the second init changed a file");
}

#[test]
fn a_dry_run_with_an_old_codex_hook_writes_nothing() {
    let sandbox = Sandbox::new();
    sandbox.write_codex_hook();
    let before = sandbox.files();
    let stdout = sandbox.succeeds(&[], &["init", "--dry-run"]);
    assert!(
        stdout.contains("Would remove the old skim hook"),
        "{stdout}"
    );
    assert!(sandbox.files() == before, "a dry run changed a file");
}

#[test]
fn uninstall_removes_the_codex_allow_rules_in_the_default_folder() {
    let vars = [("CODEX_HOME", "custom")];
    let sandbox = Sandbox::new();
    sandbox.mkdir("custom");
    sandbox.write_codex_rules(".codex");

    let before = sandbox.files();
    let stdout = sandbox.succeeds(&vars, &["init", "--uninstall", "--yes", "--dry-run"]);
    assert!(stdout.contains("skim.rules"), "{stdout}");
    assert!(sandbox.files() == before, "a dry run changed a file");

    sandbox.succeeds(&vars, &["init", "--uninstall", "--yes"]);
    assert!(!sandbox.path(".codex/rules/skim.rules").exists());
    assert!(!sandbox.path(".codex/skim-permissions.json").exists());
}

#[test]
fn init_leaves_the_codex_allow_rules_in_the_default_folder() {
    let sandbox = Sandbox::new();
    sandbox.mkdir("custom");
    sandbox.write_codex_rules(".codex");
    let rules = sandbox.read(".codex/rules/skim.rules");

    sandbox.succeeds(&[("CODEX_HOME", "custom")], &["init"]);
    assert_eq!(sandbox.read(".codex/rules/skim.rules"), rules);
    assert!(sandbox.path(".codex/skim-permissions.json").exists());
}

#[test]
fn changed_codex_allow_rules_in_the_default_folder_stay() {
    let vars = [("CODEX_HOME", "custom")];
    for (args, code) in [(&["init"][..], 0), (&["init", "--uninstall", "--yes"], 1)] {
        let sandbox = Sandbox::new();
        sandbox.mkdir("custom");
        sandbox.write_codex_rules(".codex");
        sandbox.write(".codex/rules/skim.rules", "my own rule\n");

        let output = sandbox.run(&vars, args);
        assert_eq!(output.status.code(), Some(code), "{args:?}: {output:?}");
        assert_eq!(sandbox.read(".codex/rules/skim.rules"), "my own rule\n");
        assert!(sandbox.path(".codex/skim-permissions.json").exists());
    }
}

#[test]
fn old_copilot_allow_entries_in_the_default_folder_go_after_a_move() {
    let vars = [("COPILOT_HOME", "custom")];
    for args in [&["init"][..], &["init", "--uninstall", "--yes"]] {
        let sandbox = Sandbox::new();
        sandbox.mkdir("custom");
        sandbox.write_record(".copilot", "Shell(skim df:*)", "unused");
        sandbox.write(
            ".copilot/permissions-config.json",
            r#"{"/p":{"allow":["Shell(skim df:*)","mine"]}}"#,
        );

        sandbox.succeeds(&vars, args);
        let text = sandbox.read(".copilot/permissions-config.json");
        let config: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(
            config["/p"]["allow"],
            serde_json::json!(["mine"]),
            "{args:?}"
        );
        assert!(!sandbox.path(".copilot/skim-permissions.json").exists());
    }
}

/// Each guide that a variable moves away from its default folder.
const MOVED_GUIDES: [(&str, &str, &str); 5] = [
    ("COPILOT_HOME", "custom", ".copilot/copilot-instructions.md"),
    ("GEMINI_CLI_HOME", "custom", ".gemini/GEMINI.md"),
    ("CODEX_HOME", "custom-codex", ".codex/AGENTS.md"),
    ("KIRO_HOME", "custom-kiro", ".kiro/steering/skim.md"),
    ("CLINE_DIR", "custom-cline", ".cline/rules/skim.md"),
];

fn moved_guides() -> (Sandbox, Vec<(&'static str, &'static str)>) {
    let sandbox = Sandbox::new();
    let mut vars = Vec::new();
    for (var, folder, guide) in MOVED_GUIDES {
        sandbox.mkdir(folder);
        sandbox.write(guide, USER_GUIDE);
        vars.push((var, folder));
    }
    sandbox.mkdir("custom/.gemini");
    (sandbox, vars)
}

#[test]
fn init_leaves_the_guides_in_the_default_folders() {
    let (sandbox, vars) = moved_guides();
    sandbox.succeeds(&vars, &["init"]);
    for (.., guide) in MOVED_GUIDES {
        assert_eq!(sandbox.read(guide), USER_GUIDE, "{guide}");
    }
}

#[test]
fn uninstall_removes_the_guides_in_the_default_folders() {
    let (sandbox, vars) = moved_guides();
    let before = sandbox.files();
    let stdout = sandbox.succeeds(&vars, &["init", "--uninstall", "--yes", "--dry-run"]);
    for (.., guide) in MOVED_GUIDES {
        assert!(stdout.contains(guide), "{guide}: {stdout}");
    }
    assert!(sandbox.files() == before, "a dry run changed a file");

    sandbox.succeeds(&vars, &["init", "--uninstall", "--yes"]);
    for (.., guide) in MOVED_GUIDES {
        assert_eq!(sandbox.read(guide), "my rule\n", "{guide}");
    }
}

#[test]
fn uninstall_keeps_a_default_guide_that_another_agent_reads() {
    let sandbox = Sandbox::new();
    sandbox.mkdir("custom");
    sandbox.mkdir(".claude");
    sandbox.write(".claude/CLAUDE.md", USER_GUIDE);
    sandbox.mkdir(".codex");
    symlink(
        sandbox.path(".claude/CLAUDE.md"),
        sandbox.path(".codex/AGENTS.md"),
    )
    .unwrap();

    sandbox.succeeds(
        &[("CODEX_HOME", "custom")],
        &["init", "--uninstall", "--yes", "--agent", "codex"],
    );
    assert_eq!(sandbox.read(".claude/CLAUDE.md"), USER_GUIDE);
}

#[test]
fn a_gemini_folder_link_that_leaves_the_project_stops_nothing() {
    for args in [&["init"][..], &["init", "--uninstall", "--yes"]] {
        let sandbox = Sandbox::new();
        sandbox.mkdir(".gemini");
        sandbox.mkdir("elsewhere");
        symlink(sandbox.path("elsewhere"), sandbox.path("proj/.gemini")).unwrap();

        let output = sandbox.run(&[], args);
        assert!(output.status.success(), "{args:?}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!stderr.contains("Gemini CLI hooks"), "{args:?}: {stderr}");
    }
}

#[test]
fn doctor_says_what_codex_has() {
    let sandbox = Sandbox::new();
    sandbox.mkdir(".codex");
    let line = |stdout: &str| {
        stdout
            .lines()
            .find(|line| line.starts_with("  –  codex"))
            .unwrap_or_else(|| panic!("no Codex line: {stdout}"))
            .to_owned()
    };

    let missing = line(&sandbox.succeeds(&[], &["doctor"]));
    assert!(missing.contains("skim init --agent codex"), "{missing}");
    assert!(!missing.contains("works through"), "{missing}");

    sandbox.succeeds(&[], &["init", "--agent", "codex"]);
    let present = line(&sandbox.succeeds(&[], &["doctor"]));
    assert!(present.contains("works through the guide"), "{present}");

    sandbox.write(".codex/AGENTS.override.md", "user override\n");
    let hidden = line(&sandbox.succeeds(&[], &["doctor"]));
    assert!(hidden.contains("AGENTS.override.md"), "{hidden}");
    assert!(!hidden.contains("works through"), "{hidden}");
}

#[test]
fn an_old_crush_guide_that_cannot_change_does_not_stop_the_run() {
    for (args, code) in [(&["init"][..], 0), (&["init", "--uninstall", "--yes"], 1)] {
        let sandbox = Sandbox::new();
        sandbox.mkdir(".claude");
        sandbox.mkdir(".config/crush");
        sandbox.write(".crush/AGENTS.md", USER_GUIDE);
        let folder = sandbox.path(".crush");
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o500)).unwrap();

        let output = sandbox.run(&[], args);
        fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();

        assert_eq!(output.status.code(), Some(code), "{args:?}: {output:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("Note:"), "{args:?}: {stderr}");
        assert!(stderr.contains(".crush/AGENTS.md"), "{args:?}: {stderr}");
        assert_eq!(sandbox.read(".crush/AGENTS.md"), USER_GUIDE);
        // The run went on to Claude Code.
        assert_eq!(sandbox.path(".claude/CLAUDE.md").exists(), args.len() == 1);
    }
}

#[test]
fn a_project_install_makes_no_codex_folder_and_no_extra_file() {
    let sandbox = Sandbox::new();
    sandbox.mkdir(".codex");
    sandbox.succeeds(&[], &["init", "--project", "--agent", "codex"]);
    assert!(sandbox.path("proj/AGENTS.md").is_file());
    assert!(!sandbox.path("proj/.codex").exists());

    sandbox.mkdir("proj/.codex");
    sandbox.succeeds(&[], &["init", "--project", "--agent", "codex"]);
    assert_eq!(
        fs::read_dir(sandbox.path("proj/.codex")).unwrap().count(),
        0
    );
}

#[test]
fn a_project_codex_folder_keeps_the_shared_block_only_for_another_agent() {
    for (agent_args, kept) in [
        (&["--agent", "crush"][..], true),
        (&["--agent", "codex"], false),
        (&[], false),
    ] {
        let sandbox = Sandbox::new();
        sandbox.mkdir(".codex");
        sandbox.mkdir(".config/crush");
        sandbox.mkdir("proj/.codex");
        sandbox.succeeds(&[], &["init", "--project", "--agent", "codex"]);
        let installed = sandbox.read("proj/AGENTS.md");

        let mut args = vec!["init", "--project", "--uninstall", "--yes"];
        args.extend(agent_args);
        sandbox.succeeds(&[], &args);

        if kept {
            assert_eq!(sandbox.read("proj/AGENTS.md"), installed, "{args:?}");
        } else {
            assert!(!sandbox.path("proj/AGENTS.md").exists(), "{args:?}");
        }
    }
}

#[test]
fn an_old_gemini_policy_in_the_default_folder_goes_at_uninstall() {
    let sandbox = Sandbox::new();
    sandbox.mkdir("custom/.gemini");
    let policy = "rules\n";
    sandbox.write(".gemini/policies/skim.toml", policy);
    sandbox.write_record(".gemini", "df", &format!("{:x}", Sha256::digest(policy)));

    sandbox.succeeds(
        &[("GEMINI_CLI_HOME", "custom")],
        &["init", "--uninstall", "--yes"],
    );
    assert!(!sandbox.path(".gemini/policies/skim.toml").exists());
}

/// The guide that skim writes in a project for each agent.
const PROJECT_GUIDES: [(&str, &str); 6] = [
    ("claude-code", "CLAUDE.md"),
    ("cursor", ".cursor/rules/skim.mdc"),
    ("codex", "AGENTS.md"),
    ("gemini", "GEMINI.md"),
    ("copilot", ".github/copilot-instructions.md"),
    ("crush", "AGENTS.md"),
];

const UNINSTALL_PROJECT: [&str; 4] = ["init", "--uninstall", "--project", "--yes"];

#[test]
fn a_project_uninstall_removes_each_guide_without_an_agent_folder_in_the_home() {
    for (agent, file) in PROJECT_GUIDES {
        let sandbox = Sandbox::new();
        sandbox.succeeds(&[], &["init", "--project", "--yes", "--agent", agent]);
        let guide = format!("proj/{file}");
        assert!(sandbox.read(&guide).contains("skim-start"), "{agent}");
        let removes = format!("Removed guidance from {file}");

        let preview = sandbox.succeeds(&[], &["init", "--uninstall", "--project", "--dry-run"]);
        assert!(
            preview.contains(&format!("Would remove guidance from {file}")),
            "{agent}: {preview}"
        );
        assert!(sandbox.read(&guide).contains("skim-start"), "{agent}");

        let stdout = sandbox.succeeds(&[], &UNINSTALL_PROJECT);
        assert!(stdout.contains(&removes), "{agent}: {stdout}");
        assert!(
            !stdout.contains("Nothing to uninstall"),
            "{agent}: {stdout}"
        );
        assert!(!sandbox.path(&guide).exists(), "{agent}: {stdout}");
    }
}

#[test]
fn a_project_uninstall_removes_the_guide_of_an_agent_that_the_home_does_not_show() {
    let sandbox = Sandbox::new();
    sandbox.succeeds(&[], &["init", "--project", "--yes", "--agent", "copilot"]);
    sandbox.mkdir(".claude");

    let stdout = sandbox.succeeds(&[], &UNINSTALL_PROJECT);

    assert!(
        stdout.contains("Removed guidance from .github/copilot-instructions.md"),
        "{stdout}"
    );
    assert!(!stdout.contains("Nothing to uninstall"), "{stdout}");
    assert!(
        !sandbox
            .path("proj/.github/copilot-instructions.md")
            .exists()
    );
}

#[test]
fn a_project_uninstall_lists_each_guide_before_it_asks() {
    let sandbox = Sandbox::new();
    sandbox.succeeds(&[], &["init", "--project", "--yes", "--agent", "copilot"]);

    // No terminal and no answer: skim prints the list and cancels.
    let stdout = sandbox.succeeds(&[], &["init", "--uninstall", "--project"]);

    assert!(
        stdout.contains("Remove guidance from .github/copilot-instructions.md"),
        "{stdout}"
    );
    assert!(
        sandbox
            .path("proj/.github/copilot-instructions.md")
            .exists()
    );
}

#[test]
fn a_project_uninstall_removes_only_the_text_of_skim() {
    const PLAIN_GUIDE: &str = "my rule\n";
    let sandbox = Sandbox::new();
    for (_, file) in PROJECT_GUIDES {
        sandbox.write(&format!("proj/{file}"), PLAIN_GUIDE);
    }
    // A file of the user at the path that skim uses for its own Cursor rules.
    let without_block = sandbox.files();
    let stdout = sandbox.succeeds(&[], &UNINSTALL_PROJECT);
    assert!(stdout.contains("Nothing to uninstall"), "{stdout}");
    assert_eq!(sandbox.files(), without_block);

    for (agent, _) in PROJECT_GUIDES {
        sandbox.succeeds(&[], &["init", "--project", "--yes", "--agent", agent]);
    }
    sandbox.succeeds(&[], &UNINSTALL_PROJECT);

    for (agent, file) in PROJECT_GUIDES {
        let left = sandbox.read(&format!("proj/{file}"));
        assert!(!left.contains("skim-start"), "{agent}: {left}");
        assert_eq!(left.trim_end(), PLAIN_GUIDE.trim_end(), "{agent}");
    }
}

const CODEX_PROJECT_NOTE: &str =
    "Codex does not read AGENTS.md because AGENTS.override.md is not empty.";

#[test]
fn a_project_codex_setup_names_the_override_of_the_project() {
    for args in [
        &["init", "--project", "--yes", "--agent", "codex"][..],
        &["init", "--project", "--dry-run", "--agent", "codex"],
    ] {
        let sandbox = Sandbox::new();
        sandbox.write("proj/AGENTS.override.md", "user override\n");

        let stdout = sandbox.succeeds(&[], args);

        assert_eq!(
            stdout.matches(CODEX_PROJECT_NOTE).count(),
            1,
            "{args:?}: {stdout}"
        );
        assert!(
            stdout.contains("move its text to AGENTS.md"),
            "{args:?}: {stdout}"
        );
        assert_eq!(sandbox.read("proj/AGENTS.override.md"), "user override\n");
    }
}

#[test]
fn a_project_codex_setup_gives_no_note_for_an_empty_override() {
    let sandbox = Sandbox::new();
    sandbox.write("proj/AGENTS.override.md", "");

    let stdout = sandbox.succeeds(&[], &["init", "--project", "--yes", "--agent", "codex"]);

    assert!(!stdout.contains("AGENTS.override.md"), "{stdout}");
    assert_eq!(sandbox.read("proj/AGENTS.override.md"), "");
}

#[test]
fn a_project_uninstall_keeps_a_file_outside_the_project_and_says_so() {
    let sandbox = Sandbox::new();
    sandbox.write("elsewhere/CLAUDE.md", USER_GUIDE);
    symlink(
        sandbox.path("elsewhere/CLAUDE.md"),
        sandbox.path("proj/CLAUDE.md"),
    )
    .unwrap();

    let stdout = sandbox.succeeds(&[], &UNINSTALL_PROJECT);

    assert!(
        stdout.contains("CLAUDE.md leads outside this project folder"),
        "{stdout}"
    );
    assert_eq!(sandbox.read("elsewhere/CLAUDE.md"), USER_GUIDE);
}

#[test]
fn a_project_uninstall_goes_on_after_a_hook_folder_that_leaves_the_project() {
    let sandbox = Sandbox::new();
    sandbox.succeeds(&[], &["init", "--project", "--yes", "--agent", "copilot"]);
    sandbox.mkdir("elsewhere");
    symlink(sandbox.path("elsewhere"), sandbox.path("proj/.gemini")).unwrap();

    let output = sandbox.run(&[], &UNINSTALL_PROJECT);

    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Gemini CLI"), "{stderr}");
    assert!(
        !sandbox
            .path("proj/.github/copilot-instructions.md")
            .exists()
    );
    assert_eq!(fs::read_dir(sandbox.path("elsewhere")).unwrap().count(), 0);
}
