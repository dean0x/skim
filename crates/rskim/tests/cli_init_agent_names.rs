//! `skim init` names the program that is there, and writes only for it: Devin
//! CLI and Windsurf, Cursor, and Grok Build.
#![cfg(unix)]

use std::fs;
use std::path::Path;

use tempfile::TempDir;

mod common;

const DEVIN_RULE: &str = ".devin/rules/skim.md";
const CURSOR_RULE: &str = ".cursor/rules/skim.mdc";
const GROK_GUIDE: &str = ".grok/AGENTS.md";
const START: &str = "<!-- skim-start";
const USER_TEXT: &str = "# My rules\n\n  Keep this  line.\t\n";

/// A home folder that holds each folder of `folders` and each file of `files`.
fn home_with(folders: &[&str], files: &[(&str, &str)]) -> TempDir {
    let home = TempDir::new().unwrap();
    for folder in folders {
        fs::create_dir_all(home.path().join(folder)).unwrap();
    }
    for (file, text) in files {
        let path = home.path().join(file);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    home
}

/// Run skim in the sandbox of `home`. Returns stdout and stderr.
fn run(home: &Path, args: &[&str]) -> (bool, String, String) {
    let output = common::skim_sandboxed(home).args(args).output().unwrap();
    (
        output.status.success(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
        String::from_utf8_lossy(&output.stderr).into_owned(),
    )
}

fn stdout_of(home: &Path, args: &[&str]) -> String {
    let (success, stdout, stderr) = run(home, args);
    assert!(success, "skim {args:?} failed: {stdout}{stderr}");
    stdout
}

/// The lines of `stdout` that hold `part`.
fn lines_with<'a>(stdout: &'a str, part: &str) -> Vec<&'a str> {
    stdout.lines().filter(|line| line.contains(part)).collect()
}

fn read(home: &Path, file: &str) -> String {
    fs::read_to_string(home.join(file)).unwrap()
}

// ============================================================================
// Devin CLI and Windsurf
// ============================================================================

#[test]
fn devin_cli_alone_is_named_devin_cli_on_each_run() {
    let home = home_with(&[".config/devin"], &[]);

    let first = stdout_of(home.path(), &["init"]);
    assert_eq!(
        lines_with(&first, "Devin CLI: instructions added to").len(),
        1
    );
    assert!(!first.contains("Windsurf"), "{first}");
    assert!(read(home.path(), DEVIN_RULE).starts_with("---\ntrigger: always_on\n---\n\n"));

    // The folder `~/.devin` that skim made does not make this a Windsurf.
    let second = stdout_of(home.path(), &["init"]);
    assert_eq!(lines_with(&second, "Devin CLI: no change").len(), 1);
    assert!(!second.contains("Windsurf"), "{second}");
    let dry = stdout_of(home.path(), &["init", "--uninstall", "--dry-run"]);
    assert!(dry.contains(DEVIN_RULE), "{dry}");
    let (_, doctor, _) = run(home.path(), &["doctor"]);
    assert_eq!(lines_with(&doctor, "Devin CLI  ").len(), 1, "{doctor}");
    assert!(!doctor.contains("Windsurf"), "{doctor}");

    stdout_of(home.path(), &["init", "--uninstall", "--yes"]);
    assert!(!home.path().join(DEVIN_RULE).exists());
}

#[test]
fn windsurf_keeps_its_name_unless_devin_cli_is_there_too() {
    for (folders, name, other) in [
        (&[".devin"][..], "Windsurf", "Devin CLI"),
        (&[".devin", ".config/devin"], "Devin CLI", "Windsurf"),
    ] {
        let home = home_with(folders, &[(".devin/global_rules.md", USER_TEXT)]);

        let stdout = stdout_of(home.path(), &["init"]);

        let line = format!("{name}: instructions added to");
        assert_eq!(lines_with(&stdout, &line).len(), 1, "{stdout}");
        assert!(!stdout.contains(other), "{stdout}");
        assert_eq!(lines_with(&stdout, DEVIN_RULE).len(), 1, "{stdout}");
        assert_eq!(read(home.path(), ".devin/global_rules.md"), USER_TEXT);
    }
}

// ============================================================================
// Cursor
// ============================================================================

#[test]
fn a_cursor_folder_with_nothing_of_cursor_is_not_cursor() {
    let old_rule = "<!-- skim-start v3.20.0 -->\nold\n<!-- skim-end -->\n";
    for (folders, files) in [
        (&[".cursor"][..], &[][..]),
        (&[".cursor/rules", ".cursor/extensions"], &[]),
        (&[".cursor/hooks"], &[(CURSOR_RULE, old_rule)]),
    ] {
        let home = home_with(folders, files);
        fs::create_dir_all(home.path().join(".claude")).unwrap();
        fs::create_dir_all(home.path().join(".local/bin")).unwrap();
        std::os::unix::fs::symlink(
            home.path().join("agent-host"),
            home.path().join(".local/bin/cursor-agent"),
        )
        .unwrap();
        fs::write(home.path().join("agent-host"), "").unwrap();

        let stdout = stdout_of(home.path(), &["init"]);

        assert!(!stdout.contains("Cursor"), "{folders:?}: {stdout}");
        match files {
            [] => assert!(!home.path().join(CURSOR_RULE).exists()),
            _ => assert_eq!(read(home.path(), CURSOR_RULE), old_rule),
        }
        let agents: serde_json::Value =
            serde_json::from_str(&stdout_of(home.path(), &["agents", "--json"])).unwrap();
        let cursor = agents["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|agent| agent["cli_name"] == "cursor")
            .unwrap();
        assert_eq!(cursor["detected"], false, "{folders:?}: {agents}");
    }
}

#[test]
fn a_cursor_folder_with_a_file_of_cursor_is_cursor() {
    for file in [".cursor/argv.json", ".cursor/rules/mine.mdc"] {
        let home = home_with(&[], &[(file, "{}")]);

        let stdout = stdout_of(home.path(), &["init"]);

        assert_eq!(
            lines_with(&stdout, "Cursor: instructions added to").len(),
            1,
            "{file}: {stdout}"
        );
        assert!(home.path().join(CURSOR_RULE).is_file());
    }
}

#[test]
fn a_named_cursor_install_takes_an_empty_cursor_folder() {
    let home = home_with(&[".cursor"], &[]);
    let empty_path = home.path().join("no-programs");

    let output = common::skim_sandboxed(home.path())
        .env("PATH", &empty_path)
        .args(["init", "--agent", "cursor"])
        .output()
        .unwrap();

    assert!(output.status.success(), "{output:?}");
    assert!(home.path().join(CURSOR_RULE).is_file());
}

// ============================================================================
// Grok Build
// ============================================================================

#[test]
fn grok_build_gets_a_block_after_the_text_of_the_user() {
    let home = home_with(&[".cursor"], &[(GROK_GUIDE, USER_TEXT)]);

    let stdout = stdout_of(home.path(), &["init"]);

    assert_eq!(
        lines_with(&stdout, "Grok Build: instructions added to").len(),
        1,
        "{stdout}"
    );
    assert!(!stdout.contains("Cursor"), "{stdout}");
    let text = read(home.path(), GROK_GUIDE);
    assert!(text.starts_with(&format!("{USER_TEXT}\n{START}")), "{text}");
    assert!(!text.to_ascii_lowercase().contains("hook"), "{text}");
    assert!(text.ends_with("<!-- skim-end -->\n"), "{text}");
}

#[test]
fn grok_build_without_a_guide_gets_a_new_one() {
    let home = home_with(&[".grok"], &[]);

    let stdout = stdout_of(home.path(), &["init"]);

    assert_eq!(lines_with(&stdout, "Grok Build: ").len(), 1, "{stdout}");
    assert!(read(home.path(), GROK_GUIDE).starts_with(START));
}

#[test]
fn grok_build_with_a_guide_of_another_name_gets_nothing() {
    for name in [
        "Agents.md",
        "AGENT.md",
        "CLAUDE.md",
        "Claude.md",
        "CLAUDE.local.md",
        "agents.md",
    ] {
        let file = format!(".grok/{name}");
        let home = home_with(&[".claude"], &[(&file, USER_TEXT)]);

        let stdout = stdout_of(home.path(), &["init"]);

        assert!(!stdout.contains("Grok"), "{name}: {stdout}");
        let entries: Vec<_> = fs::read_dir(home.path().join(".grok"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(entries, [name], "{name}");
        assert_eq!(read(home.path(), &file), USER_TEXT, "{name}");
    }
}

#[test]
fn a_grok_guide_that_links_to_the_guide_of_an_agent_is_written_once() {
    let home = home_with(&[".claude", ".grok"], &[(".claude/CLAUDE.md", USER_TEXT)]);
    std::os::unix::fs::symlink(
        home.path().join(".claude/CLAUDE.md"),
        home.path().join(GROK_GUIDE),
    )
    .unwrap();

    let first = stdout_of(home.path(), &["init"]);
    let written = read(home.path(), ".claude/CLAUDE.md");
    let second = stdout_of(home.path(), &["init"]);

    assert!(!first.contains("Grok"), "{first}");
    assert_eq!(lines_with(&first, "CLAUDE.md").len(), 1, "{first}");
    assert!(!second.contains("changed guidance"), "{second}");
    assert_eq!(read(home.path(), ".claude/CLAUDE.md"), written);
}

#[test]
fn uninstall_and_doctor_agree_with_the_grok_install() {
    let home = home_with(&[], &[(GROK_GUIDE, USER_TEXT)]);

    let dry = stdout_of(home.path(), &["init", "--dry-run"]);
    assert!(dry.contains("[dry-run] Grok Build"), "{dry}");
    assert_eq!(read(home.path(), GROK_GUIDE), USER_TEXT);

    stdout_of(home.path(), &["init"]);
    let (_, doctor, _) = run(home.path(), &["doctor"]);
    assert_eq!(lines_with(&doctor, "Grok Build  ").len(), 1, "{doctor}");
    let dry = stdout_of(home.path(), &["init", "--uninstall", "--dry-run"]);
    assert!(dry.contains(GROK_GUIDE), "{dry}");

    stdout_of(home.path(), &["init", "--uninstall", "--yes"]);
    // The remover trims the space at the end of the file.
    let text = read(home.path(), GROK_GUIDE);
    assert_eq!(text.trim_end(), USER_TEXT.trim_end());
}

// ============================================================================
// Uninstall of what an earlier skim wrote
// ============================================================================

#[test]
fn uninstall_and_doctor_name_the_rule_of_a_cursor_that_is_not_there() {
    let home = home_with(&[".cursor"], &[]);
    // An earlier skim wrote the rule: here the named install writes it.
    stdout_of(home.path(), &["init", "--agent", "cursor"]);

    let (_, doctor, _) = run(home.path(), &["doctor"]);
    let line = lines_with(&doctor, CURSOR_RULE);
    assert_eq!(line.len(), 1, "{doctor}");
    assert!(
        line[0].contains("run `skim init --uninstall --agent cursor`"),
        "{doctor}"
    );
    let dry = stdout_of(home.path(), &["init", "--uninstall", "--dry-run"]);
    assert!(
        dry.contains("[dry-run] Would remove guidance from"),
        "{dry}"
    );
    assert!(home.path().join(CURSOR_RULE).is_file());

    let removed = stdout_of(home.path(), &["init", "--uninstall", "--yes"]);

    assert_eq!(lines_with(&removed, "Removed guidance from").len(), 1);
    assert!(!home.path().join(CURSOR_RULE).exists());
}

// ============================================================================
// No folder for a program that is not there
// ============================================================================

#[test]
fn init_makes_no_folder_for_a_program_that_is_not_there() {
    let home = home_with(&[".claude", ".cursor"], &[]);

    stdout_of(home.path(), &["init"]);

    for folder in [".grok", ".devin", ".cursor/rules"] {
        assert!(!home.path().join(folder).exists(), "{folder}");
    }
}
