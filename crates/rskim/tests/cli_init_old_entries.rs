//! `skim init` and `skim init --uninstall` remove old skim entries.
//! User entries and files for other named agents stay.

mod common;

use std::fs;
use std::path::{Path, PathBuf};

use predicates::prelude::*;
use predicates::str::contains;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tempfile::TempDir;

/// A sandbox home with the project folder `proj`.
struct Setup {
    home: TempDir,
}

impl Setup {
    fn new() -> Self {
        let home = TempDir::new().expect("sandbox home");
        fs::create_dir_all(home.path().join("proj")).expect("project folder");
        Self { home }
    }

    fn path(&self, file: &str) -> PathBuf {
        self.home.path().join(file)
    }

    fn write(&self, file: &str, text: &str) {
        let path = self.path(file);
        fs::create_dir_all(path.parent().expect("parent")).expect("folder");
        fs::write(path, text).expect("file");
    }

    fn read(&self, file: &str) -> String {
        fs::read_to_string(self.path(file)).expect("file")
    }

    fn json(&self, file: &str) -> Value {
        serde_json::from_str(&self.read(file)).expect("JSON")
    }

    /// `skim init` with `args` in the project folder.
    fn init(&self, args: &[&str]) -> assert_cmd::assert::Assert {
        common::skim_sandboxed(self.home.path())
            .current_dir(self.path("proj"))
            .arg("init")
            .args(args)
            .assert()
    }

    fn doctor(&self) -> assert_cmd::assert::Assert {
        common::skim_sandboxed(self.home.path())
            .current_dir(self.path("proj"))
            .env("PATH", common::hermetic_path())
            .arg("doctor")
            .assert()
    }

    /// `skim init` with `args`, and `answer` to its question.
    fn answer(&self, args: &[&str], answer: &str) -> assert_cmd::assert::Assert {
        common::skim_sandboxed(self.home.path())
            .current_dir(self.path("proj"))
            .arg("init")
            .args(args)
            .write_stdin(answer)
            .assert()
            .success()
    }
}

/// The entry that earlier versions wrote for a hook script in `folder`.
fn old_entry(folder: &Path) -> Value {
    let script = folder.join("hooks").join("skim-rewrite.sh");
    json!({
        "matcher": "Bash",
        "hooks": [{ "type": "command", "command": script, "timeout": 5 }]
    })
}

const OLD_SCRIPT: &str = "#!/usr/bin/env bash\n# skim-hook v3.14.0\n";

const CURSOR_FILES: [&str; 4] = [
    ".cursor/hooks.json",
    ".cursor/settings.json",
    "proj/.cursor/hooks.json",
    "proj/.cursor/settings.json",
];
const COPILOT_FILES: [&str; 3] = [
    ".copilot/hooks/skim.json",
    "proj/.github/hooks/skim.json",
    ".github/settings.json",
];

fn write_retired_entries(setup: &Setup, file: &str, entries: [Value; 2], user: Value) -> Value {
    let config = |before, after| {
        json!({
            "version": 1,
            "hooks": { "preToolUse": before, "PreToolUse": after, "postToolUse": [] },
            "options": {"debug": false},
        })
    };
    setup.write(
        file,
        &config(json!([entries[0], user]), json!([entries[1], user])).to_string(),
    );
    config(json!([user]), json!([user]))
}

#[test]
fn init_and_uninstall_keep_user_entries_in_cursor_and_copilot_files() {
    for uninstall in [false, true] {
        let setup = Setup::new();
        let cursor = CURSOR_FILES.map(|file| {
            write_retired_entries(
                &setup,
                file,
                [
                    json!({"command": "./hooks/skim-rewrite.sh"}),
                    old_entry(setup.path(file).parent().expect("parent")),
                ],
                json!({"command": "./hooks/my-skim-rewrite.sh"}),
            )
        });
        let copilot = COPILOT_FILES.map(|file| {
            write_retired_entries(
                &setup,
                file,
                [
                    json!({"bash": "./hooks/skim-rewrite.sh"}),
                    json!({"bash": "\"/my folder/skim-rewrite.sh\""}),
                ],
                json!({"bash": "./hooks/skim-rewrite.sh.backup"}),
            )
        });
        let mut args = vec!["--no-wrappers", "--yes"];
        if uninstall {
            args.push("--uninstall");
        } else {
            fs::create_dir_all(setup.path(".claude")).unwrap();
        }
        let mut dry_run = args.clone();
        dry_run.push("--dry-run");
        let files = CURSOR_FILES
            .into_iter()
            .chain(COPILOT_FILES)
            .collect::<Vec<_>>();
        let before = files
            .iter()
            .map(|file| setup.read(file))
            .collect::<Vec<_>>();
        let init = |args: &[&str]| {
            common::skim_sandboxed(setup.home.path())
                .current_dir(setup.path("proj"))
                .env_remove("COPILOT_HOME")
                .arg("init")
                .args(args)
                .assert()
                .success()
        };
        init(&dry_run);
        assert_eq!(
            files
                .iter()
                .map(|file| setup.read(file))
                .collect::<Vec<_>>(),
            before
        );

        init(&args);
        for (file, expected) in files.iter().zip(cursor.into_iter().chain(copilot)) {
            assert_eq!(setup.json(file).to_string(), expected.to_string(), "{file}");
        }
        let after = files
            .iter()
            .map(|file| setup.read(file))
            .collect::<Vec<_>>();
        init(&args);
        assert_eq!(
            files
                .iter()
                .map(|file| setup.read(file))
                .collect::<Vec<_>>(),
            after
        );
    }
}

#[test]
fn doctor_reports_old_entries_in_each_scope_until_init_removes_them() {
    let copilot = [COPILOT_FILES[0], COPILOT_FILES[1], ".copilot/settings.json"];
    let cases = [
        ("cursor", CURSOR_FILES.as_slice(), "command"),
        ("copilot", copilot.as_slice(), "bash"),
    ];
    for (agent, files, key) in cases {
        let script = format!(".{agent}/hooks/skim-rewrite.sh");
        for file in files {
            let setup = Setup::new();
            setup.write(&script, "#!/usr/bin/env bash\n# skim-hook v3.14.0\n");
            let user = json!({key: "echo user"});
            let before = json!({"hooks": {"preToolUse": [
                {key: "./hooks/skim-rewrite.sh"}, user
            ]}})
            .to_string();
            setup.write(file, &before);
            setup.doctor().code(1).stdout(
                contains(format!("{agent}  old hook entry present"))
                    .and(contains(format!("skim init --agent {agent}")))
                    .and(contains(setup.path(file).to_string_lossy().as_ref())),
            );
            assert_eq!(
                fs::read(setup.path(file)).unwrap(),
                before.as_bytes(),
                "{file}"
            );

            setup
                .init(&["--agent", agent, "--yes", "--no-guidance", "--no-wrappers"])
                .success();
            assert!(setup.path(&script).is_file(), "{script}");
            assert_eq!(setup.json(file), json!({"hooks": {"preToolUse": [user]}}));
            let after = fs::read(setup.path(file)).unwrap();
            setup
                .doctor()
                .success()
                .stdout(contains("old hook entry present").not());
            assert_eq!(fs::read(setup.path(file)).unwrap(), after, "{file}");
        }
    }
}

#[test]
fn doctor_reports_no_drift_for_user_entries_or_invalid_json() {
    let setup = Setup::new();
    const USER: &str = r#"{"hooks":{"preToolUse":[{"command":"echo user"}]}}"#;
    const INVALID: &str = "{ invalid json";
    for (file, text) in [(CURSOR_FILES[0], USER), (COPILOT_FILES[0], INVALID)] {
        setup.write(file, text);
    }
    setup
        .doctor()
        .success()
        .stdout(contains("old hook entry present").not());
    assert_eq!(setup.read(CURSOR_FILES[0]), USER);
    assert_eq!(setup.read(COPILOT_FILES[0]), INVALID);
}

#[test]
fn a_named_agent_limits_cleanup_to_its_own_files() {
    const CURSOR_SCRIPT: &str = ".cursor/hooks/skim-rewrite.sh";
    const COPILOT_SCRIPT: &str = ".copilot/hooks/skim-rewrite.sh";
    const PERMISSIONS: &str = ".copilot/permissions-config.json";
    const RECORD: &str = ".copilot/skim-permissions.json";
    const SCRIPT: &str = "#!/usr/bin/env bash\n# skim-hook v3.14.0\n";
    const CURSOR: &str = r#"{"hooks":{"preToolUse":[{"command":"./hooks/skim-rewrite.sh"}]}}"#;
    const COPILOT: &str = r#"{"hooks":{"preToolUse":[{"bash":"./hooks/skim-rewrite.sh"}]}}"#;
    const ALLOW: &str = r#"{"/project":{"allow":["Bash(skim df:*)","Bash(mine:*)"]}}"#;
    const SEED: &str = r#"{"version":1,"tier":"seed","entries":["Bash(skim df:*)"],"source_mirrors":{},"config_hash":""}"#;

    for uninstall in [false, true] {
        for agent in ["claude-code", "cursor", "copilot"] {
            let setup = Setup::new();
            for file in CURSOR_FILES {
                setup.write(file, CURSOR);
            }
            for file in &COPILOT_FILES[..2] {
                setup.write(file, COPILOT);
            }
            setup.write(CURSOR_SCRIPT, SCRIPT);
            setup.write(COPILOT_SCRIPT, SCRIPT);
            setup.write(PERMISSIONS, ALLOW);
            setup.write(RECORD, SEED);
            let mut args = vec!["--agent", agent, "--yes", "--no-guidance", "--no-wrappers"];
            args.extend(uninstall.then_some("--uninstall"));
            setup.init(&args).success();

            for file in CURSOR_FILES {
                if agent == "cursor" {
                    assert_eq!(setup.json(file), json!({}), "{args:?} {file}");
                } else {
                    assert_eq!(setup.read(file), CURSOR, "{args:?} {file}");
                }
            }
            for file in &COPILOT_FILES[..2] {
                if agent == "copilot" {
                    assert_eq!(setup.json(file), json!({}), "{args:?} {file}");
                } else {
                    assert_eq!(setup.read(file), COPILOT, "{args:?} {file}");
                }
            }
            for (script, owner) in [(CURSOR_SCRIPT, "cursor"), (COPILOT_SCRIPT, "copilot")] {
                if uninstall && agent == owner {
                    assert!(!setup.path(script).exists(), "{args:?} {script}");
                } else {
                    assert_eq!(setup.read(script), SCRIPT, "{args:?} {script}");
                }
            }
            if agent == "copilot" {
                assert_eq!(
                    setup.json(PERMISSIONS),
                    json!({"/project":{"allow":["Bash(mine:*)"]}}),
                    "{args:?} {PERMISSIONS}"
                );
                assert!(!setup.path(RECORD).exists(), "{args:?} {RECORD}");
            } else {
                assert_eq!(setup.read(PERMISSIONS), ALLOW, "{args:?} {PERMISSIONS}");
                assert_eq!(setup.read(RECORD), SEED, "{args:?} {RECORD}");
            }
        }
    }
}

#[test]
fn cleanup_without_a_named_agent_does_not_require_agent_detection() {
    for uninstall in [false, true] {
        let setup = Setup::new();
        fs::create_dir_all(setup.path(".claude")).unwrap();
        let cursor = "proj/.cursor/hooks.json";
        let copilot = "proj/.github/hooks/skim.json";
        setup.write(
            cursor,
            r#"{"hooks":{"preToolUse":[{"command":"./hooks/skim-rewrite.sh"}]}}"#,
        );
        setup.write(
            copilot,
            r#"{"hooks":{"preToolUse":[{"bash":"./hooks/skim-rewrite.sh"}]}}"#,
        );
        let mut args = vec!["--yes", "--no-guidance", "--no-wrappers"];
        args.extend(uninstall.then_some("--uninstall"));
        setup.init(&args).success();
        assert_eq!(setup.json(cursor), json!({}), "{args:?}");
        assert_eq!(setup.json(copilot), json!({}), "{args:?}");
    }
}

#[test]
fn malformed_copilot_hook_file_stays_with_one_note() {
    let setup = Setup::new();
    let file = "proj/.github/hooks/skim.json";
    setup.write(file, "{broken");
    setup
        .init(&["--uninstall", "--yes", "--agent", "copilot"])
        .success()
        .stderr(contains("Note: did not change").count(1))
        .stderr(contains("skim.json"));
    assert_eq!(setup.read(file), "{broken");
}

#[cfg(unix)]
#[test]
fn project_cleanup_leaves_a_copilot_hook_file_outside_the_project() {
    let setup = Setup::new();
    setup.write(
        "other.json",
        r#"{"hooks":{"preToolUse":[{"bash":"./skim-rewrite.sh"}]}}"#,
    );
    fs::create_dir_all(setup.path("proj/.github/hooks")).unwrap();
    std::os::unix::fs::symlink(
        setup.path("other.json"),
        setup.path("proj/.github/hooks/skim.json"),
    )
    .unwrap();
    setup
        .init(&["--uninstall", "--yes", "--agent", "copilot"])
        .code(1)
        .stdout(contains("Nothing to uninstall").not())
        .stderr(contains("skim.json"));
    assert!(setup.read("other.json").contains("./skim-rewrite.sh"));
    assert!(setup.path("proj/.github/hooks/skim.json").is_symlink());
}

#[test]
fn init_writes_no_cursor_or_copilot_hook() {
    let setup = Setup::new();
    for (agent, config) in [("cursor", "proj/.cursor"), ("copilot", "proj/.github")] {
        setup.init(&["--project", "--agent", agent]).success();
        assert!(!setup.path(&format!("{config}/hooks")).exists());
        assert!(!setup.path(&format!("{config}/hooks.json")).exists());
    }
}

#[test]
fn copilot_script_stays_in_the_run_that_removes_its_entry() {
    let setup = Setup::new();
    let script = ".copilot/hooks/skim-rewrite.sh";
    setup.write(script, "#!/usr/bin/env bash\n# skim-hook v3.14.0\n");
    setup.write(
        ".copilot/hooks/skim.json",
        r#"{"version":1,"hooks":{"preToolUse":[{"bash":"./hooks/skim-rewrite.sh"},{"bash":"./user.sh"}]}}"#,
    );
    setup
        .init(&["--agent", "copilot", "--no-guidance"])
        .success()
        .stdout(contains("restart open Copilot sessions"));
    assert_eq!(
        setup.read(script),
        "#!/usr/bin/env bash\n# skim-hook v3.14.0\n"
    );
    setup
        .init(&["--uninstall", "--yes", "--agent", "copilot"])
        .success()
        .stdout(contains("restart open Copilot sessions"));
    assert!(!setup.path(script).exists());
    assert_eq!(
        setup.json(".copilot/hooks/skim.json")["hooks"]["preToolUse"],
        json!([{"bash":"./user.sh"}])
    );
}

#[test]
fn cursor_entry_goes_if_the_project_path_has_a_space() {
    for init_first in [true, false] {
        let setup = Setup::new();
        // Skim writes the resolved path of the project.
        let folder = setup
            .home
            .path()
            .canonicalize()
            .unwrap()
            .join("my proj/.cursor");
        let file = "my proj/.cursor/hooks.json";
        let script = folder.join("hooks/skim-rewrite.sh");
        let user = json!({"command": "./user.sh"});
        setup.write(
            file,
            &json!({"hooks":{"preToolUse":[{"command": script}, user]}}).to_string(),
        );
        fs::create_dir_all(script.parent().unwrap()).unwrap();
        fs::write(&script, "#!/usr/bin/env bash\n# skim-hook v3.14.0\n").unwrap();
        let init = |args: &[&str]| {
            common::skim_sandboxed(setup.home.path())
                .current_dir(setup.path("my proj"))
                .args(["init", "--project", "--agent", "cursor", "--yes"])
                .args(args)
                .assert()
                .success()
        };
        if init_first {
            init(&[]);
            assert_eq!(setup.json(file)["hooks"]["preToolUse"], json!([user]));
        }
        init(&["--uninstall"]);
        assert_eq!(setup.json(file)["hooks"]["preToolUse"], json!([user]));
        assert!(!script.exists());
    }
}

#[test]
fn cleanup_keeps_user_commands_that_mention_the_script() {
    for (agent, file, field) in [
        ("cursor", "proj/.cursor/hooks.json", "command"),
        ("copilot", "proj/.github/hooks/skim.json", "bash"),
    ] {
        let setup = Setup::new();
        let script = "./hooks/skim-rewrite.sh";
        let keep = json!([
            {field: "echo ./hooks/skim-rewrite.sh"},
            {field: "/bin/bash ./hooks/skim-rewrite.sh"},
            {field: "./prepare && ./hooks/skim-rewrite.sh"},
            {field: "./hooks/skim-rewrite.sh --mine"},
        ]);
        let mut entries = keep.clone();
        entries.as_array_mut().unwrap().push(json!({field: script}));
        setup.write(file, &json!({"hooks":{"preToolUse":entries}}).to_string());
        let path = format!(
            "{}/hooks/skim-rewrite.sh",
            file.split("/hooks").next().unwrap()
        );
        setup.write(&path, "#!/usr/bin/env bash\n# skim-hook v3.14.0\n");
        setup
            .init(&["--uninstall", "--yes", "--agent", agent])
            .success();
        assert_eq!(setup.json(file)["hooks"]["preToolUse"], keep);
        assert!(setup.path(&path).is_file());
    }
}

#[test]
fn cleanup_keeps_the_other_command_in_a_copilot_entry() {
    let setup = Setup::new();
    let file = "proj/.github/hooks/skim.json";
    setup.write(file, r#"{"hooks":{"preToolUse":[{"type":"command","bash":"./hooks/skim-rewrite.sh","powershell":"./user.ps1","timeoutSec":5}]}}"#);
    setup.init(&["--agent", "copilot", "--project"]).success();
    assert_eq!(
        setup.json(file)["hooks"]["preToolUse"],
        json!([
            {"type":"command","powershell":"./user.ps1","timeoutSec":5}
        ])
    );
}

/// Refusal, EOF and a dry run must all leave every file byte-identical.
fn check_retired_uninstall_consent(setup: &Setup, args: &[&str], files: &[&str]) {
    let snapshot = || {
        files
            .iter()
            .map(|file| fs::read(setup.path(file)).ok())
            .collect::<Vec<_>>()
    };
    let before = snapshot();
    assert!(before.iter().all(Option::is_some));
    for answer in ["n\n", ""] {
        let result = setup.answer(args, answer);
        assert_eq!(snapshot(), before, "files changed with answer {answer:?}");
        let stdout = String::from_utf8_lossy(&result.get_output().stdout);
        assert_eq!(stdout.matches("Proceed?").count(), 1, "{stdout}");
        assert!(stdout.contains("Cancelled."), "{stdout}");
        let (plan, _) = stdout.split_once("Proceed?").expect("question");
        for file in files {
            assert!(plan.contains(file), "{file} is missing from {plan}");
        }
    }

    let dry_run: Vec<_> = args.iter().copied().chain(["--dry-run"]).collect();
    setup
        .answer(&dry_run, "")
        .stdout(contains("Proceed?").not());
    assert_eq!(snapshot(), before, "files changed in a dry run");

    let yes: Vec<_> = args.iter().copied().chain(["--yes"]).collect();
    setup
        .answer(&yes, "")
        .stdout(contains("Proceed?").not())
        .stdout(contains("Nothing to uninstall").not());
}

#[test]
fn uninstall_asks_before_it_changes_retired_cursor_files_without_an_agent() {
    let setup = Setup::new();
    let config = "proj/.cursor/hooks.json";
    let script = "proj/.cursor/hooks/skim-rewrite.sh";
    let record = "proj/.cursor/hooks/skim-cursor.sha256";
    setup.write(
        config,
        r#"{"hooks":{"preToolUse":[{"command":"./hooks/skim-rewrite.sh"}]}}"#,
    );
    setup.write(script, "#!/usr/bin/env bash\n# skim-hook v3.14.0\n");
    setup.write(record, "invalid record\n");

    check_retired_uninstall_consent(
        &setup,
        &["--uninstall", "--force"],
        &[config, script, record],
    );
    assert_eq!(setup.json(config), json!({}));
    assert!(!setup.path(script).exists());
    assert!(!setup.path(record).exists());
}

#[test]
fn uninstall_asks_before_it_changes_retired_copilot_files() {
    let setup = Setup::new();
    let config = ".copilot/hooks/skim.json";
    let script = ".copilot/hooks/skim-rewrite.sh";
    let record = ".copilot/hooks/skim-copilot.sha256";
    let permissions = ".copilot/permissions-config.json";
    let permission_record = ".copilot/skim-permissions.json";
    let content = "#!/usr/bin/env bash\n# skim-hook v3.14.0\n";
    setup.write(
        config,
        r#"{"version":1,"hooks":{"preToolUse":[{"bash":"./hooks/skim-rewrite.sh"}]}}"#,
    );
    setup.write(script, content);
    setup.write(record, &format!("sha256:{:x}\n", Sha256::digest(content)));
    setup.write(
        permissions,
        r#"{"project":{"allow":["Bash(skim ls *)","Bash(echo *)"]}}"#,
    );
    setup.write(
        permission_record,
        r#"{"version":1,"tier":"seed","entries":["Bash(skim ls *)"],"source_mirrors":{},"config_hash":"old"}"#,
    );

    check_retired_uninstall_consent(
        &setup,
        &["--uninstall", "--agent", "copilot"],
        &[config, script, record, permissions, permission_record],
    );
    assert_eq!(setup.json(config), json!({"version":1,"hooks":{}}));
    assert_eq!(
        setup.json(permissions),
        json!({"project":{"allow":["Bash(echo *)"]}})
    );
    for file in [script, record, permission_record] {
        assert!(!setup.path(file).exists(), "{file}");
    }
}

#[test]
fn uninstall_keeps_the_script_if_its_record_is_not_valid() {
    let setup = Setup::new();
    let script = "proj/.github/hooks/skim-rewrite.sh";
    let record = "proj/.github/hooks/skim-copilot.sha256";
    let agent = ["--agent", "copilot"];
    fs::create_dir_all(setup.path(".copilot")).unwrap();
    setup
        .init(&[&agent[..], &["--wrappers"]].concat())
        .success();
    setup.write(script, OLD_SCRIPT);
    setup.write(record, "incomplete");
    let uninstall = [&agent[..], &["--uninstall", "--yes"]].concat();
    setup
        .init(&uninstall)
        .code(1)
        .stdout(contains("Nothing to uninstall").not())
        .stderr(contains("does not match its record; use --force"));
    assert!(!setup.path(".skim/bin").exists(), "the wrappers must go");
    // Nothing else is left, so this run has no question to ask.
    setup
        .init(&[&agent[..], &["--uninstall"]].concat())
        .code(1)
        .stdout(
            contains("Nothing to uninstall")
                .or(contains("Proceed?"))
                .not(),
        );
    setup
        .init(&agent)
        .success()
        .stderr(contains("use --force").not());
    assert_eq!(setup.read(script), OLD_SCRIPT);
    assert_eq!(setup.read(record), "incomplete");

    setup
        .init(&[&uninstall[..], &["--force"]].concat())
        .success();
    assert!(!setup.path(script).exists());
    assert!(!setup.path(record).exists());
}

/// The script goes, the record does not. The output must say exactly that, and
/// the next run must finish the work.
#[test]
fn uninstall_fails_if_only_the_script_record_stays() {
    let setup = Setup::new();
    let script = ".cursor/hooks/skim-rewrite.sh";
    let record = ".cursor/hooks/skim-cursor.sha256";
    setup.write(script, OLD_SCRIPT);
    // A folder at the name of the record: the delete of a file fails.
    fs::create_dir_all(setup.path(record)).unwrap();
    let uninstall = ["--uninstall", "--yes", "--force", "--agent", "cursor"];
    setup
        .init(&uninstall)
        .code(1)
        .stdout(contains("Removed the old skim hook script"))
        .stdout(contains("hook record").not())
        .stderr(contains("did not change").count(1))
        .stderr(contains("skim-cursor.sha256"))
        .stderr(contains("skim-rewrite.sh").not());
    assert!(!setup.path(script).exists());
    assert!(setup.path(record).exists());

    fs::remove_dir(setup.path(record)).unwrap();
    setup.write(record, "left\n");
    setup
        .init(&uninstall)
        .success()
        .stdout(contains("Removed the old skim hook record"));
    assert!(!setup.path(record).exists());
}

/// The script of an agent with a hook also goes when its record stays.
#[test]
fn uninstall_of_claude_code_fails_if_the_script_record_stays() {
    let setup = Setup::new();
    let hooks = setup.path(".claude/hooks");
    fs::create_dir_all(setup.path(".claude")).unwrap();
    setup.init(&["--agent", "claude-code"]).success();
    let record = hooks.join("skim-claude-code.sha256");
    fs::remove_file(&record).unwrap();
    fs::create_dir(&record).unwrap();
    setup
        .init(&["--uninstall", "--yes", "--force", "--agent", "claude-code"])
        .code(1)
        .stderr(contains("did not remove").and(contains("skim-claude-code.sha256")));
    assert!(!hooks.join("skim-rewrite.sh").exists());
    assert!(!setup.read(".claude/settings.json").contains("skim-rewrite"));
}

/// `skim init` gives a note for a failed write. An uninstall also fails.
#[cfg(unix)]
#[test]
fn a_failed_config_write_fails_the_uninstall_only() {
    use std::os::unix::fs::PermissionsExt as _;

    for (agent, file, text) in [
        (
            "cursor",
            "proj/.cursor/hooks.json",
            r#"{"hooks":{"preToolUse":[{"command":"./hooks/skim-rewrite.sh"}]}}"#,
        ),
        (
            "crush",
            CRUSH_FILES[0],
            r#"{"hooks":{"PreToolUse":[{"hooks":[{"command":"/x/skim-rewrite.sh"}]}]}}"#,
        ),
    ] {
        let setup = Setup::new();
        let dir = if agent == "crush" {
            ".config/crush"
        } else {
            ".cursor"
        };
        fs::create_dir_all(setup.path(dir)).unwrap();
        setup.write(file, text);
        let folder = setup.path(file).parent().unwrap().to_path_buf();
        let set_mode = |mode| fs::set_permissions(&folder, fs::Permissions::from_mode(mode));
        set_mode(0o500).unwrap();
        let args = ["--no-guidance", "--no-wrappers", "--agent", agent];
        let init = setup.init(&args);
        let uninstall = setup.init(&[&args[..], &["--uninstall", "--yes"]].concat());
        set_mode(0o700).unwrap();
        init.success().stderr(contains("did not change"));
        uninstall
            .code(1)
            .stdout(contains("Nothing to uninstall").not())
            .stderr(contains("did not change"));
        assert_eq!(setup.read(file), text, "{agent}");
    }
}

/// A hook file that skim cannot read can start the script, so the script stays.
#[test]
fn uninstall_fails_if_an_unread_hook_file_keeps_the_script() {
    let setup = Setup::new();
    let script = ".cursor/hooks/skim-rewrite.sh";
    setup.write(script, OLD_SCRIPT);
    setup.write("proj/.cursor/hooks.json", "{broken");
    setup
        .init(&["--uninstall", "--yes", "--agent", "cursor"])
        .code(1)
        .stdout(contains("Nothing to uninstall").not())
        .stderr(contains("could not check each hook file"));
    assert_eq!(setup.read(script), OLD_SCRIPT);
}

#[test]
fn uninstall_keeps_a_script_named_by_a_user_hook() {
    for file in ["proj/.github/hooks/user.json", ".copilot/hooks/user.json"] {
        let setup = Setup::new();
        let script = "proj/.github/hooks/skim-rewrite.sh";
        setup.write(script, "#!/usr/bin/env bash\n# skim-hook v3.14.0\n");
        let other = json!({"version":1,"hooks":{"postToolUse":[{"bash":setup.path(script)}]}});
        setup.write(file, &other.to_string());
        setup
            .init(&["--uninstall", "--project", "--yes", "--agent", "copilot"])
            .success();
        assert!(setup.path(script).exists(), "{file} still names the script");
    }
}

/// Make a hook file older than the time that init keeps a script.
fn make_old(setup: &Setup, file: &str) {
    let two_days = std::time::Duration::from_secs(2 * 24 * 60 * 60);
    fs::File::options()
        .write(true)
        .open(setup.path(file))
        .and_then(|open| open.set_modified(std::time::SystemTime::now() - two_days))
        .expect("old file time");
}

/// An open session can still start the script after its entry went, so a project
/// init keeps it for a day. Then it removes the script and its record.
#[test]
fn a_project_init_removes_a_script_that_no_hook_file_names() {
    for (agent, entry_file, entry, script, record) in [
        (
            "cursor",
            "proj/.cursor/hooks.json",
            r#"{"hooks":{"preToolUse":[{"command":"./hooks/skim-rewrite.sh"}]}}"#,
            "proj/.cursor/hooks/skim-rewrite.sh",
            "proj/.cursor/hooks/skim-cursor.sha256",
        ),
        (
            "copilot",
            "proj/.github/hooks/skim.json",
            r#"{"hooks":{"preToolUse":[{"bash":"./hooks/skim-rewrite.sh"}]}}"#,
            "proj/.github/hooks/skim-rewrite.sh",
            "proj/.github/hooks/skim-copilot.sha256",
        ),
    ] {
        let setup = Setup::new();
        for folder in [".cursor", ".copilot", ".github"] {
            fs::create_dir_all(setup.path(folder)).unwrap();
        }
        setup.write(entry_file, entry);
        make_old(&setup, entry_file);
        setup.write(script, OLD_SCRIPT);
        setup.write(record, &record_of(OLD_SCRIPT));
        let there = || [script, record].map(|file| setup.path(file).exists());
        let init = |args: &[&str]| {
            let args = [&["--agent", agent, "--no-guidance"][..], args].concat();
            setup.init(&args).success()
        };

        init(&["--project", "--dry-run"]).stdout(contains("hook script").not());
        init(&["--project"]);
        assert_eq!(there(), [true, true], "{agent}: the entry went in this run");
        init(&["--project"]);
        assert_eq!(there(), [true, true], "{agent}: the entry went today");
        make_old(&setup, entry_file);

        init(&[]);
        assert_eq!(there(), [true, true], "{agent}: a global init");
        init(&["--project", "--dry-run"]).stdout(contains("Would remove the old skim hook script"));
        assert_eq!(there(), [true, true], "{agent}: a dry run");
        init(&["--project"])
            .stdout(contains("Removed the old skim hook script"))
            .stdout(contains("restart open Copilot sessions").not());
        assert_eq!(there(), [false, false], "{agent}");
        init(&["--project"]).stdout(contains("old skim hook").not());
    }
}

/// Skim cannot see the hooks of other projects, so no init removes a global
/// script. A hook of another project that starts it still works.
#[cfg(unix)]
#[test]
fn a_project_hook_that_names_the_global_script_works_after_init() {
    use std::os::unix::fs::PermissionsExt as _;

    const WORKS: &str = "#!/usr/bin/env bash\n# skim-hook v3.14.0\necho works\n";
    for (agent, _, record) in SCRIPT_AND_RECORD {
        let setup = Setup::new();
        let script = format!(".{agent}/hooks/skim-rewrite.sh");
        setup.write(&script, WORKS);
        setup.write(record, &record_of(WORKS));
        let mode = fs::Permissions::from_mode(0o755);
        fs::set_permissions(setup.path(&script), mode).unwrap();
        let (hook_file, field) = match agent {
            "cursor" => ("other/.cursor/hooks.json", "command"),
            _ => ("other/.github/hooks/mine.json", "bash"),
        };
        let hook = json!({"hooks": {"preToolUse": [{field: setup.path(&script)}]}});
        setup.write(hook_file, &hook.to_string());

        // The project folder of `proj` is a link to the global folder.
        let folder = if agent == "cursor" {
            ".cursor"
        } else {
            ".github"
        };
        for linked in [false, true] {
            if linked {
                let link = setup.path("proj").join(folder);
                fs::create_dir_all(&link).unwrap();
                let hooks = setup.path(&format!(".{agent}/hooks"));
                std::os::unix::fs::symlink(hooks, link.join("hooks")).unwrap();
            }
            for args in [
                &["--agent", agent][..],
                &["--agent", agent, "--force"],
                &["--agent", agent, "--project"],
            ] {
                setup.init(args).stdout(contains("hook script").not());
                let hook = setup.json(hook_file);
                let command = hook["hooks"]["preToolUse"][0][field].as_str().unwrap();
                let mode = fs::metadata(command).expect(command).permissions().mode();
                assert_eq!(mode & 0o777, 0o755, "{args:?} linked={linked}");
                assert_eq!(fs::read_to_string(command).unwrap(), WORKS, "{args:?}");
                assert!(setup.path(record).exists(), "{args:?} linked={linked}");
            }
        }
    }
}

/// The hooks folder of an agent can be a link to the one of Claude Code.
#[cfg(unix)]
#[test]
fn the_live_script_of_claude_code_stays_behind_a_link() {
    for (agent, folder) in [("cursor", ".cursor"), ("copilot", ".copilot")] {
        for last in [
            &[][..],
            &["--uninstall", "--yes"],
            &["--uninstall", "--yes", "--force"],
        ] {
            let setup = Setup::new();
            fs::create_dir_all(setup.path(".claude")).unwrap();
            fs::create_dir_all(setup.path(folder)).unwrap();
            setup.init(&["--agent", "claude-code"]).success();
            let hooks = setup.path(".claude/hooks");
            std::os::unix::fs::symlink(&hooks, setup.path(folder).join("hooks")).unwrap();
            // A record that an earlier install for this agent left.
            for has_record in [false, true] {
                if has_record {
                    setup.write(&format!(".claude/hooks/skim-{agent}.sha256"), "old\n");
                }
                let args = [&["--agent", agent, "--no-guidance"][..], last].concat();
                setup.init(&args).success();
                assert!(hooks.join("skim-rewrite.sh").exists(), "{args:?}");
                assert!(hooks.join("skim-claude-code.sha256").exists(), "{args:?}");
            }
        }
    }
}

/// Init keeps each script that the user can still need, and gives no note.
#[test]
fn init_keeps_a_script_that_is_in_use_or_changed() {
    const USER: &str = "#!/bin/sh\necho mine\n";
    for (case, agent, script, record, text, other) in [
        (
            "a user hook names it",
            "cursor",
            "proj/.cursor/hooks/skim-rewrite.sh",
            "proj/.cursor/hooks/skim-cursor.sha256",
            OLD_SCRIPT,
            Some((
                "proj/.cursor/hooks.json",
                r#"{"hooks":{"postToolUse":[{"command":"./hooks/skim-rewrite.sh --x"}]}}"#,
            )),
        ),
        (
            "a user file of Copilot names it",
            "copilot",
            "proj/.github/hooks/skim-rewrite.sh",
            "proj/.github/hooks/skim-copilot.sha256",
            OLD_SCRIPT,
            Some((
                "proj/.github/hooks/user.json",
                r#"{"hooks":{"postToolUse":[{"bash":"./hooks/skim-rewrite.sh --x"}]}}"#,
            )),
        ),
        (
            "the settings of Copilot name it",
            "copilot",
            "proj/.github/hooks/skim-rewrite.sh",
            "proj/.github/hooks/skim-copilot.sha256",
            OLD_SCRIPT,
            Some((
                "proj/.github/copilot/settings.json",
                "// mine\n{\"hooks\":{\"postToolUse\":[{\"bash\":\"./.github/hooks/skim-rewrite.sh\"}]}}",
            )),
        ),
        (
            "a hook file does not parse",
            "copilot",
            "proj/.github/hooks/skim-rewrite.sh",
            "proj/.github/hooks/skim-copilot.sha256",
            OLD_SCRIPT,
            Some(("proj/.github/hooks/user.json", "{broken")),
        ),
        (
            "the user changed it",
            "cursor",
            "proj/.cursor/hooks/skim-rewrite.sh",
            "proj/.cursor/hooks/skim-cursor.sha256",
            USER,
            None,
        ),
    ] {
        let setup = Setup::new();
        setup.write(script, text);
        setup.write(record, &record_of(OLD_SCRIPT));
        if let Some((file, config)) = other {
            setup.write(file, config);
            make_old(&setup, file);
        }
        for last in [&[][..], &["--force"]] {
            let args = [&["--project", "--agent", agent, "--no-guidance"][..], last].concat();
            setup.init(&args).success().stderr(contains("script").not());
            assert_eq!(setup.read(script), text, "{case} {last:?}");
            assert!(setup.path(record).exists(), "{case} {last:?}");
        }
    }
}

/// An uninstall that could remove only the script leaves its record.
#[test]
fn uninstall_removes_a_record_that_stayed_alone() {
    let setup = Setup::new();
    let record = ".claude/hooks/skim-claude-code.sha256";
    setup.write(record, "left\n");
    let agent = ["--uninstall", "--agent", "claude-code"];
    setup
        .answer(&agent, "n\n")
        .stdout(contains("Remove hook record").and(contains("Nothing to uninstall").not()));
    assert!(setup.path(record).exists());
    setup
        .init(&[&agent[..], &["--yes"]].concat())
        .success()
        .stdout(contains("skim-claude-code.sha256"))
        .stdout(contains("Nothing to uninstall").not());
    assert!(!setup.path(record).exists());
}

/// The entry in a settings file that skim cannot read still starts the script.
#[test]
fn uninstall_keeps_the_hook_if_it_cannot_read_the_settings() {
    let setup = Setup::new();
    fs::create_dir_all(setup.path(".claude")).unwrap();
    setup.init(&["--agent", "claude-code"]).success();
    let settings = ".claude/settings.json";
    let script = ".claude/hooks/skim-rewrite.sh";
    let broken = format!("{},", setup.read(settings));
    setup.write(settings, &broken);
    setup
        .answer(&["--agent", "claude-code", "--uninstall"], "n\n")
        .stdout(contains("Keep the hook, because skim cannot read"))
        .stdout(contains("Remove").not());
    for args in [&["--agent", "claude-code"][..], &[]] {
        setup
            .init(&[args, &["--uninstall", "--yes"]].concat())
            .code(1)
            .stdout(contains("uninstalled").not())
            .stdout(contains("Nothing to uninstall").not())
            .stderr(contains("could not read").and(contains("settings.json")));
        assert_eq!(setup.read(settings), broken, "{args:?}");
        assert!(setup.path(script).exists(), "{args:?}");
    }

    // A file that does not name the script does not stop the uninstall.
    setup.write(settings, "{broken");
    setup
        .init(&["--agent", "claude-code", "--uninstall", "--yes"])
        .success();
    assert!(!setup.path(script).exists());
}

/// A part that skim cannot remove gives exit code 1.
#[cfg(unix)]
#[test]
fn uninstall_fails_if_the_wrappers_or_the_allow_entries_stay() {
    use std::os::unix::fs::PermissionsExt as _;

    let setup = Setup::new();
    fs::create_dir_all(setup.path(".claude")).unwrap();
    setup
        .init(&["--agent", "claude-code", "--wrappers"])
        .success();
    let wrappers = setup.path(".skim/bin");
    let set_mode = |mode| fs::set_permissions(&wrappers, fs::Permissions::from_mode(mode));
    set_mode(0o500).unwrap();
    let result = setup.init(&["--uninstall", "--yes", "--agent", "claude-code"]);
    set_mode(0o700).unwrap();
    result.code(1).stderr(contains("could not remove wrappers"));

    let setup = Setup::new();
    fs::create_dir_all(setup.path(".claude")).unwrap();
    setup.init(&["--agent", "claude-code"]).success();
    setup.write(".claude/skim-permissions.json", "{broken");
    setup
        .init(&["--uninstall", "--yes", "--agent", "claude-code"])
        .code(1)
        .stderr(contains("could not remove seeded permissions"));
    assert!(!setup.path(".claude/hooks/skim-rewrite.sh").exists());
}

const SCRIPT_AND_RECORD: [(&str, &str, &str); 2] = [
    (
        "cursor",
        ".cursor/hooks/skim-rewrite.sh",
        ".cursor/hooks/skim-cursor.sha256",
    ),
    (
        "copilot",
        ".copilot/hooks/skim-rewrite.sh",
        ".copilot/hooks/skim-copilot.sha256",
    ),
];

fn record_of(script: &str) -> String {
    format!("sha256:{:x}  skim-rewrite.sh\n", Sha256::digest(script))
}

#[test]
fn uninstall_removes_only_a_script_that_skim_wrote() {
    const USER: &str = "#!/bin/sh\necho mine\n";
    // The script, the text that the record is for, `--force`, "the script goes",
    // and the exit code.
    for (text, recorded, force, goes, code) in [
        (OLD_SCRIPT, Some(OLD_SCRIPT), false, true, 0),
        (OLD_SCRIPT, None, false, true, 0),
        (USER, Some(OLD_SCRIPT), false, false, 1),
        (USER, Some(OLD_SCRIPT), true, true, 0),
        (USER, None, false, false, 0),
        (USER, None, true, false, 0),
    ] {
        for (agent, script, record) in SCRIPT_AND_RECORD {
            let case = format!("{agent} {text:?} {recorded:?} force={force}");
            let setup = Setup::new();
            setup.write(script, text);
            if let Some(recorded) = recorded {
                setup.write(record, &record_of(recorded));
            }
            let mut args = vec!["--uninstall", "--yes", "--agent", agent];
            args.extend(force.then_some("--force"));
            let result = setup.init(&args);
            assert_eq!(result.get_output().status.code(), Some(code), "{case}");
            assert_eq!(setup.path(script).exists(), !goes, "{case}");
            assert_eq!(
                setup.path(record).exists(),
                recorded.is_some() && !goes,
                "{case}"
            );
            if !goes {
                assert_eq!(setup.read(script), text, "{case}");
            }
        }
    }
}

/// Another hook file can start the Copilot script. Keep the script if skim
/// cannot read each of them.
#[test]
fn uninstall_keeps_the_copilot_script_if_it_cannot_check_each_hook_file() {
    let (agent, script, record) = SCRIPT_AND_RECORD[1];
    let uninstall = ["--uninstall", "--yes", "--agent", agent];
    // The script and its record are two of the 50 files that skim checks.
    for (files, text, goes) in [(48, "{}", true), (49, "{}", false), (1, "{broken", false)] {
        let setup = Setup::new();
        for index in 0..files {
            setup.write(&format!(".copilot/hooks/user-{index}.json"), text);
        }
        // Without a script there is nothing to keep.
        setup
            .init(&uninstall)
            .success()
            .stderr(contains("kept the Copilot script").not());

        setup.write(script, OLD_SCRIPT);
        setup.write(record, &record_of(OLD_SCRIPT));
        setup
            .init(&uninstall)
            .code(i32::from(!goes))
            .stderr(contains("kept the Copilot script").count(usize::from(!goes)));
        for file in [script, record] {
            assert_eq!(setup.path(file).exists(), !goes, "{files} {text} {file}");
        }
    }
}

const CRUSH_FILES: [&str; 2] = ["proj/.crush/crush.json", ".crush/crush.json"];

/// Put the old entry between two hooks of the user, with other content around.
fn write_mixed_config(setup: &Setup, file: &str) -> Value {
    let entry = old_entry(setup.path(file).parent().expect("parent"));
    let first = json!({ "matcher": "^bash$", "command": "./check.sh" });
    let last = json!({ "command": "./log.sh", "name": "log" });
    let config = |hooks: Value| {
        json!({
            "models": { "large": { "model": "m" } },
            "hooks": { "PreToolUse": hooks, "PostToolUse": [last] },
            "options": { "debug": false }
        })
    };
    setup.write(file, &config(json!([first, entry, last])).to_string());
    config(json!([first, last]))
}

#[test]
fn init_writes_no_crush_hook_and_sets_up_the_instructions() {
    let setup = Setup::new();
    setup
        .init(&["--agent", "crush", "--project"])
        .success()
        .stdout(contains("skim does not change commands in Crush yet"));
    assert!(!setup.path("proj/.crush").exists());
    let guidance = setup.read("proj/AGENTS.md");
    assert!(guidance.contains("<!-- skim-start"), "{guidance}");

    setup
        .init(&["--agent", "crush", "--project"])
        .success()
        .stdout(contains("Crush: no change"));
    assert_eq!(setup.read("proj/AGENTS.md"), guidance);

    fs::create_dir_all(setup.path(".config/crush")).unwrap();
    setup.init(&["--agent", "crush"]).success();
    assert!(!setup.path(".config/crush/crush.json").exists());
    assert!(!setup.path(".config/crush/hooks").exists());
    let guidance = setup.read(".config/crush/CRUSH.md");
    assert!(guidance.contains("<!-- skim-start"), "{guidance}");
    assert!(!guidance.contains("rewrite hook"), "{guidance}");
}

#[test]
fn init_and_uninstall_remove_the_old_crush_entry_and_keep_the_rest() {
    for args in [
        &["--agent", "crush"][..],
        &["--agent", "crush", "--project"],
        &["--yes"],
        &["--uninstall", "--yes", "--agent", "crush"],
        &["--uninstall", "--yes", "--agent", "crush", "--project"],
        &["--uninstall", "--yes"],
    ] {
        let setup = Setup::new();
        fs::create_dir_all(setup.path(".config/crush")).unwrap();
        let expected = CRUSH_FILES.map(|file| write_mixed_config(&setup, file));
        let result = setup.init(args).success();
        for (file, expected) in CRUSH_FILES.iter().zip(&expected) {
            assert_eq!(&setup.json(file), expected, "{args:?} {file}");
            // The order of the keys also stays.
            assert_eq!(setup.json(file).to_string(), expected.to_string());
        }
        result.stdout(contains("Removed the old skim hook entry").count(2));

        let before = CRUSH_FILES.map(|file| setup.read(file));
        setup
            .init(args)
            .success()
            .stdout(contains("old skim hook entry").not());
        assert_eq!(CRUSH_FILES.map(|file| setup.read(file)), before, "{args:?}");
    }
}

/// The project file goes back to normal also when Crush is not found in the home
/// folder, because Crush keeps its own configuration in another place.
#[test]
fn a_plain_init_removes_the_old_crush_entry_when_no_crush_folder_is_in_the_home() {
    let setup = Setup::new();
    fs::create_dir_all(setup.path(".claude")).unwrap();
    let entry = old_entry(&setup.path("proj/.crush"));
    let config = json!({ "hooks": { "PreToolUse": [entry] } });
    setup.write(CRUSH_FILES[0], &config.to_string());
    setup.init(&["--yes"]).success();
    assert_eq!(setup.json(CRUSH_FILES[0]), json!({}));
    assert!(!setup.path(".crush").exists());
}

#[test]
fn an_entry_that_skim_did_not_write_stays() {
    let script = "/home/me/.crush/hooks/skim-rewrite.sh";
    for hooks in [
        // Registered by hand in the form that Crush reads.
        json!([{ "matcher": "^bash$", "command": script }]),
        json!([{ "command": "./x.sh", "hooks": [{ "command": script }] }]),
        json!([{ "matcher": "Bash", "hooks": [{ "command": "./my-skim-rewrite-check" }] }]),
        json!([{ "matcher": "Bash", "hooks": [] }]),
        json!({ "not": "a list" }),
    ] {
        let setup = Setup::new();
        let config = json!({ "hooks": { "PreToolUse": hooks } }).to_string();
        setup.write(CRUSH_FILES[0], &config);
        setup.init(&["--agent", "crush", "--project"]).success();
        assert_eq!(setup.read(CRUSH_FILES[0]), config);
    }

    // Another command in the same entry stays.
    let setup = Setup::new();
    let mut entry = old_entry(&setup.path("proj/.crush"));
    let own = json!({ "type": "command", "command": "./own.sh" });
    entry["hooks"].as_array_mut().unwrap().push(own.clone());
    let config = json!({ "hooks": { "PreToolUse": [entry] } });
    setup.write(CRUSH_FILES[0], &config.to_string());
    setup.init(&["--agent", "crush", "--project"]).success();
    assert_eq!(
        setup.json(CRUSH_FILES[0]),
        json!({ "hooks": { "PreToolUse": [{ "matcher": "Bash", "hooks": [own] }] } })
    );
}

#[test]
fn a_crush_config_that_does_not_parse_stays_and_one_line_tells_it() {
    for args in [&["--agent", "crush"][..], &["--uninstall", "--yes"]] {
        for text in ["{ \"hooks\": // mine\n skim-rewrite.sh", "\u{0}"] {
            let setup = Setup::new();
            fs::create_dir_all(setup.path(".config/crush")).unwrap();
            setup.write(CRUSH_FILES[0], text);
            let is_incomplete = args.contains(&"--uninstall") && text.contains("skim-rewrite.sh");
            let result = setup.init(args).code(i32::from(is_incomplete));
            assert_eq!(setup.read(CRUSH_FILES[0]), text);
            let stderr = String::from_utf8(result.get_output().stderr.clone()).unwrap();
            let notes: Vec<_> = stderr
                .lines()
                .filter(|l| l.contains("crush.json"))
                .collect();
            assert_eq!(notes.len(), 1, "{stderr}");
            assert!(notes[0].contains("did not change"), "{stderr}");
        }
    }
}

#[test]
fn a_dry_run_and_an_install_for_another_agent_leave_the_crush_config() {
    for (args, is_named) in [
        (&["--agent", "crush", "--dry-run"][..], true),
        (
            &["--uninstall", "--yes", "--agent", "crush", "--dry-run"],
            true,
        ),
        (&["--agent", "claude-code"], false),
    ] {
        let setup = Setup::new();
        fs::create_dir_all(setup.path(".config/crush")).unwrap();
        for file in CRUSH_FILES {
            write_mixed_config(&setup, file);
        }
        let before = CRUSH_FILES.map(|file| setup.read(file));
        let result = setup.init(args).success();
        assert_eq!(CRUSH_FILES.map(|file| setup.read(file)), before, "{args:?}");
        let count = if is_named { 2 } else { 0 };
        result.stdout(contains("Would remove the old skim hook entry").count(count));
    }
}

/// An uninstall also takes the files of the old hook, the instructions and, for
/// the home folder, the wrapper links.
#[test]
fn uninstall_removes_each_part_of_a_crush_setup() {
    let setup = Setup::new();
    fs::create_dir_all(setup.path(".config/crush")).unwrap();
    let entry = old_entry(&setup.path(".crush"));
    let config = json!({ "hooks": { "PreToolUse": [entry] } });
    setup.write(CRUSH_FILES[1], &config.to_string());
    setup.write(
        ".crush/hooks/skim-rewrite.sh",
        "#!/usr/bin/env bash\n# skim-hook v3.0.0\n",
    );
    setup.init(&["--agent", "crush", "--wrappers"]).success();
    let wrappers = setup.path(".skim/bin");
    assert!(wrappers.exists());

    setup
        .init(&["--uninstall", "--yes", "--agent", "crush"])
        .success();
    assert!(!setup.path(".crush/hooks/skim-rewrite.sh").exists());
    assert!(!setup.path(".config/crush/CRUSH.md").exists());
    assert!(!wrappers.exists());

    // The same without a file of the old hook.
    setup.init(&["--agent", "crush", "--wrappers"]).success();
    assert!(wrappers.exists());
    setup
        .init(&["--uninstall", "--yes", "--agent", "crush"])
        .success();
    assert!(!setup.path(".config/crush/CRUSH.md").exists());
    assert!(!wrappers.exists());
}

/// The links go also when the setup has no instructions.
#[test]
fn uninstall_of_crush_removes_wrapper_links_without_instructions() {
    let setup = Setup::new();
    fs::create_dir_all(setup.path(".config/crush")).unwrap();
    setup
        .init(&["--agent", "crush", "--wrappers", "--no-guidance"])
        .success();
    let wrappers = setup.path(".skim/bin");
    let uninstall = &["--uninstall", "--agent", "crush"][..];
    setup
        .answer(uninstall, "n\n")
        .stdout(contains("Remove the PATH wrappers"))
        .stdout(contains("Cancelled."));
    assert!(wrappers.exists());
    setup.answer(uninstall, "y\n");
    assert!(!wrappers.exists());
    setup
        .init(&["--uninstall", "--yes", "--agent", "crush"])
        .success()
        .stdout(contains("Nothing to uninstall"));
}

#[test]
fn uninstall_asks_before_it_changes_the_crush_config() {
    let setup = Setup::new();
    let config = write_mixed_config(&setup, CRUSH_FILES[0]);
    let before = setup.read(CRUSH_FILES[0]);
    let uninstall = &["--uninstall", "--agent", "crush", "--project"][..];
    setup
        .answer(uninstall, "n\n")
        .stdout(contains("Cancelled."));
    assert_eq!(setup.read(CRUSH_FILES[0]), before);
    setup.answer(uninstall, "y\n");
    assert_eq!(setup.json(CRUSH_FILES[0]), config);
}

const POLICY: &str = ".gemini/policies/skim.toml";
const RECORD: &str = ".gemini/skim-permissions.json";

/// The policy file of an earlier version, with the record that skim keeps of it.
fn write_old_policy(setup: &Setup) -> String {
    let text = "# skim-managed tool permissions\n\n[[rule]]\naction = \"allow\"\n\
                tool = \"run_shell_command\"\npattern = \"skim df\"\n";
    setup.write(POLICY, text);
    let record = json!({
        "version": 1,
        "tier": "seed",
        "entries": ["skim df"],
        "source_mirrors": {},
        "config_hash": format!("{:x}", Sha256::digest(text)),
    });
    setup.write(RECORD, &record.to_string());
    text.to_string()
}

#[test]
fn init_and_uninstall_remove_the_old_gemini_policy_file() {
    for args in [
        &["--agent", "gemini"][..],
        &["--agent", "gemini", "--no-permissions"],
        &["--uninstall", "--yes", "--agent", "gemini"],
    ] {
        let setup = Setup::new();
        fs::create_dir_all(setup.path(".gemini")).unwrap();
        setup.init(&["--agent", "gemini"]).success();
        write_old_policy(&setup);
        setup.write(".gemini/policies/mine.toml", "# mine\n");
        setup
            .init(args)
            .success()
            .stdout(contains("Removed the old policy file"));
        assert!(!setup.path(POLICY).exists(), "{args:?}");
        assert!(!setup.path(RECORD).exists(), "{args:?}");
        assert_eq!(setup.read(".gemini/policies/mine.toml"), "# mine\n");
    }

    // Also without a hook.
    let setup = Setup::new();
    write_old_policy(&setup);
    let uninstall = ["--uninstall", "--yes", "--agent", "gemini"];
    setup
        .init(&[&uninstall[..], &["--dry-run"]].concat())
        .success()
        .stdout(contains("Would remove the old policy file"));
    assert!(setup.path(POLICY).exists());
    setup.init(&uninstall).success();
    assert!(!setup.path(POLICY).exists());
}

/// The instructions speak of a hook only where the hook changes commands.
#[test]
fn only_the_claude_code_instructions_speak_of_a_rewrite_hook() {
    let setup = Setup::new();
    for (agent, file, has_hook) in [
        ("claude-code", "proj/CLAUDE.md", true),
        ("cursor", "proj/.cursor/rules/skim.mdc", false),
        ("gemini", "proj/GEMINI.md", false),
        ("copilot", "proj/.github/copilot-instructions.md", false),
        ("codex", "proj/AGENTS.md", false),
    ] {
        setup.init(&["--agent", agent, "--project"]).success();
        let text = setup.read(file);
        assert!(text.contains("<!-- skim-start"), "{agent}");
        assert_eq!(
            text.to_ascii_lowercase().contains("hook"),
            has_hook,
            "{agent}"
        );
    }
}

#[test]
fn a_permission_request_for_an_agent_without_them_gets_a_plain_answer() {
    let setup = Setup::new();
    for (agent, name) in [("gemini", "Gemini CLI"), ("crush", "Crush")] {
        let dir = if agent == "crush" {
            ".config/crush"
        } else {
            ".gemini"
        };
        fs::create_dir_all(setup.path(dir)).unwrap();
        setup
            .init(&["--agent", agent, "--permissions"])
            .success()
            .stdout(contains(format!("skim writes no permissions for {name}")))
            .stdout(contains("Re-run").not());
    }
    assert!(!setup.path(".gemini/policies").exists());
}

#[test]
fn a_gemini_policy_file_that_changed_or_a_dry_run_leaves_it() {
    let setup = Setup::new();
    let text = write_old_policy(&setup);
    setup
        .init(&["--agent", "gemini", "--dry-run"])
        .success()
        .stdout(contains("Would remove the old policy file"));
    assert_eq!(setup.read(POLICY), text);

    let changed = text + "# my note\n";
    setup.write(POLICY, &changed);
    setup
        .init(&["--agent", "gemini"])
        .success()
        .stderr(contains("skim.toml"));
    assert_eq!(setup.read(POLICY), changed);

    fs::remove_file(setup.path(RECORD)).unwrap();
    setup
        .init(&["--agent", "gemini"])
        .success()
        .stderr(contains("skim.toml"));
    assert_eq!(setup.read(POLICY), changed);
}

/// Crush reads more configuration files than skim checks, so a hook can still
/// start the script after `init`.
#[test]
fn init_keeps_the_old_crush_script() {
    let script = ".crush/hooks/skim-rewrite.sh";
    for args in [
        &["--agent", "crush"][..],
        &["--agent", "crush", "--project"],
        &["--yes"],
    ] {
        let setup = Setup::new();
        fs::create_dir_all(setup.path(".config/crush")).unwrap();
        setup.write(script, OLD_SCRIPT);
        setup.write(&format!("proj/{script}"), OLD_SCRIPT);
        setup.init(args).success();
        assert_eq!(setup.read(script), OLD_SCRIPT, "{args:?}");
        assert_eq!(
            setup.read(&format!("proj/{script}")),
            OLD_SCRIPT,
            "{args:?}"
        );
    }
}
