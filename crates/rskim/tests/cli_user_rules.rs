//! The user's own ask and deny rules hold for a command that the hook changes.
//!
//! Each test runs the built binary in hook mode in a sandbox home. No response
//! means that the command runs as typed, and the host applies its rules to it.

mod common;

use serde_json::{Value, json};
use std::path::{Path, PathBuf};

/// A sandbox home with a project folder below it.
struct Rig {
    home: tempfile::TempDir,
}

impl Rig {
    fn new() -> Self {
        let rig = Self {
            home: tempfile::tempdir().expect("temp home"),
        };
        std::fs::create_dir_all(rig.path("project/sub")).expect("project folder");
        rig
    }

    fn with_rules(permissions: Value) -> Self {
        let rig = Self::new();
        rig.write(".claude/settings.json", &settings(permissions));
        rig
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.home.path().join(relative)
    }

    fn write(&self, relative: &str, text: &str) {
        let path = self.path(relative);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("folder");
        std::fs::write(path, text).expect("file");
    }

    /// The `hookSpecificOutput` for `command`, `None` when skim sends nothing.
    fn hook(&self, command: &str) -> Option<Value> {
        self.hook_in("default", &self.path("project"), command)
    }

    fn hook_in(&self, mode: &str, cwd: &Path, command: &str) -> Option<Value> {
        let input = json!({
            "hook_event_name": "PreToolUse",
            "permission_mode": mode,
            "tool_name": "Bash",
            "tool_input": { "command": command },
            "cwd": cwd,
        });
        let output = common::skim_sandboxed(self.home.path())
            .args(["rewrite", "--hook", "--agent", "claude-code"])
            .env("PATH", common::rewrite_stub_path())
            .timeout(std::time::Duration::from_secs(20))
            .write_stdin(input.to_string())
            .output()
            .expect("run the hook");
        assert!(output.status.success(), "{command}");
        assert!(output.stderr.is_empty(), "{command}");
        if output.stdout.is_empty() {
            return None;
        }
        let response: Value = serde_json::from_slice(&output.stdout).expect("JSON response");
        Some(response["hookSpecificOutput"].clone())
    }

    fn assert_as_typed(&self, command: &str) {
        assert_eq!(self.hook(command), None, "{command} must run as typed");
    }

    fn assert_changed(&self, command: &str) {
        let output = self.hook(command).unwrap_or_else(|| panic!("{command}"));
        let changed = output["updatedInput"]["command"].as_str().expect("command");
        assert!(changed.contains("skim "), "{command} -> {changed}");
        assert!(output.get("permissionDecision").is_none(), "{command}");
    }
}

fn settings(permissions: Value) -> String {
    json!({ "permissions": permissions }).to_string()
}

#[test]
fn a_command_without_a_matching_rule_is_changed() {
    let rig = Rig::with_rules(json!({
        "allow": ["Bash(git log *)"], "deny": ["Bash(git push *)"], "ask": ["Bash(rm *)"]
    }));
    rig.assert_changed("git log -n 5");
    rig.assert_changed("ls -la && git status");
    Rig::new().assert_changed("git log -n 5");
}

#[test]
fn a_command_with_a_deny_or_ask_rule_runs_as_typed() {
    for kind in ["deny", "ask"] {
        for rule in ["Bash(git log *)", "Bash(git log:*)", "Bash", "Bash(git *)"] {
            let rig = Rig::with_rules(json!({ kind: [rule] }));
            rig.assert_as_typed("git log -n 5");
            rig.assert_as_typed("ls -la && git log -n 5");
            rig.assert_as_typed("A=1 git log -n 5 2>&1");
        }
    }
}

/// The rule check reads the first word after the assignments. This holds only
/// while skim changes no command that another program starts.
#[test]
fn a_command_behind_another_program_runs_as_typed() {
    let rig = Rig::new();
    for start in [
        "timeout 5",
        "time",
        "nice -n 5",
        "nohup",
        "stdbuf -oL",
        "command",
        "builtin",
        "noglob",
        "xargs",
        "sudo",
        "exec",
        "watch",
        "!",
        "{",
        "if",
        "then",
        "do",
    ] {
        rig.assert_as_typed(&format!("{start} git log -n 5"));
        rig.assert_as_typed(&format!("{start} curl https://example.com"));
    }
}

#[test]
fn rules_of_the_project_and_the_repository_hold() {
    for (file, cwd) in [
        ("project/.claude/settings.json", "project"),
        ("project/.claude/settings.local.json", "project"),
        ("project/.claude/settings.local.json", "project/sub"),
        (".managed/managed-settings.json", "project"),
        (".managed/managed-settings.d/team.json", "project"),
    ] {
        let rig = Rig::new();
        rig.write("project/.git/HEAD", "ref: refs/heads/main\n");
        rig.write(file, &settings(json!({ "deny": ["Bash(git log *)"] })));
        let found = rig.hook_in("default", &rig.path(cwd), "git log -n 5");
        assert_eq!(found, None, "{file} from {cwd}");
        rig.assert_changed("git status");
    }
}

#[test]
fn a_rules_file_that_is_not_readable_leaves_the_command_as_typed() {
    for text in ["", "{", r#"{"permissions":{"deny":"Bash"}}"#] {
        let rig = Rig::new();
        rig.write(".claude/settings.json", text);
        rig.assert_as_typed("git log -n 5");
    }
    let rig = Rig::new();
    std::fs::create_dir_all(rig.path(".claude/settings.json")).expect("folder");
    rig.assert_as_typed("git log -n 5");
}

#[cfg(unix)]
#[test]
fn a_linked_settings_file_counts_as_its_target() {
    for (permissions, is_changed) in [
        (json!({}), true),
        (json!({ "ask": ["Bash(git log *)"] }), false),
    ] {
        let rig = Rig::new();
        rig.write("dotfiles/claude.json", &settings(permissions));
        std::fs::create_dir_all(rig.path(".claude")).expect("folder");
        std::os::unix::fs::symlink(
            rig.path("dotfiles/claude.json"),
            rig.path(".claude/settings.json"),
        )
        .expect("link");
        assert_eq!(rig.hook("git log -n 5").is_some(), is_changed);
    }
}

/// skim masks the output of `curl`, so the change stays and the answer of the
/// rules goes with it, in auto mode too.
#[test]
fn a_masked_command_keeps_the_mask_and_passes_the_answer_on() {
    let changed = json!({ "command": "skim curl https://example.com" });
    for mode in ["default", "auto"] {
        for (permissions, decision, input) in [
            (json!({}), Value::Null, &changed),
            (json!({ "ask": ["Bash(curl *)"] }), json!("ask"), &changed),
            (
                json!({ "deny": ["Bash(curl *)"] }),
                json!("deny"),
                &Value::Null,
            ),
            (json!({ "deny": ["Bash(curl)"] }), json!("ask"), &changed),
            (json!({ "deny": 1 }), json!("ask"), &changed),
        ] {
            let rig = Rig::with_rules(permissions.clone());
            let output = rig
                .hook_in(mode, &rig.path("project"), "curl https://example.com")
                .expect("a response");
            assert_eq!(output["permissionDecision"], decision, "{permissions}");
            assert_eq!(&output["updatedInput"], input, "{permissions}");
        }
    }
}

/// A deny rule for a path holds for the file commands that skim changes.
#[test]
fn a_file_command_with_a_denied_path_runs_as_typed() {
    let rig = Rig::with_rules(json!({ "deny": ["Read(./private.*)", "Read(./closed/**)"] }));
    for command in [
        "cat private.json",
        "head private.ts",
        "tail -n 5 private.md",
        "head {private,public}.ts",
        "wc -l private.txt",
        "ls closed",
        "find closed",
        "git diff private.txt",
        "ls -la && head private.ts",
        "cd sub && head ../private.ts",
        "head $F.ts",
    ] {
        rig.assert_as_typed(command);
    }
    for command in [
        "cat public.json",
        "head public.ts",
        "ls",
        "cd sub && ls",
        "git diff",
        "git status private.txt",
    ] {
        rig.assert_changed(command);
    }
    let asks = Rig::with_rules(json!({ "ask": ["Read(./private.ts)"] }));
    asks.assert_changed("head private.ts");
}

/// skim does not change a search, so a path rule for its file does not stop the change of
/// the other commands. The host checks the answer, and there the search is as typed.
#[test]
fn a_search_next_to_a_changed_command_keeps_its_text_for_the_path_rule() {
    let rules = ["Read(./private.txt)", "Read(**/private.txt)"];
    for permissions in [json!({ "deny": rules }), json!({ "ask": rules })] {
        let rig = Rig::with_rules(permissions.clone());
        for search in [
            "grep x private.txt",
            "grep -rn 'x y' ./private.txt",
            "rg \"$X\" private.txt",
        ] {
            for (typed, changed) in [
                (
                    format!("cargo test && {search}"),
                    format!("skim cargo test && {search}"),
                ),
                (
                    format!("{search}; cargo test"),
                    format!("{search} ; skim cargo test"),
                ),
            ] {
                let expected = json!({
                    "hookEventName": "PreToolUse",
                    "updatedInput": { "command": changed },
                });
                assert_eq!(rig.hook(&typed), Some(expected), "{permissions}: {typed}");
            }
            rig.assert_as_typed(search);
        }
    }
    let denies = Rig::with_rules(json!({ "deny": rules }));
    for command in [
        "cat private.txt && cargo test",
        "cargo test && cat private.txt",
        "cargo test; head -n 5 ./private.txt",
        "cargo test && grep x private.txt && tail private.txt",
    ] {
        denies.assert_as_typed(command);
    }
}

/// Claude Code reads exit code 1 of a typed `grep` or `rg` as "no match", not as an error.
#[test]
fn a_search_runs_as_typed() {
    let searches = [
        "grep -rn x src",
        "grep -r x src",
        "grep x file",
        "rg x",
        "grep x file | cat",
        "A=1 rg x 2>&1",
    ];
    let mut rigs = vec![Rig::new()];
    for kind in ["deny", "ask"] {
        rigs.push(Rig::with_rules(
            json!({ kind: ["Bash(grep *)", "Bash(rg *)", "Read(./file)"] }),
        ));
    }
    for command in searches {
        for rig in &rigs {
            rig.assert_as_typed(command);
        }
    }

    let command = "cargo test && grep x file; ls -la";
    let output = rigs[0].hook(command).expect("a response");
    assert_eq!(
        output["updatedInput"]["command"],
        "skim cargo test && grep x file ; skim ls -la"
    );
    for rig in &rigs[1..] {
        rig.assert_as_typed(command);
    }
}
