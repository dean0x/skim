//! `skim init` asks nothing, and `skim init --uninstall` asks once.
//!
//! The other init tests have no terminal, so they cannot see a question that
//! shows only on one. Here stdin is a real terminal (a pty). A run that waits
//! for an answer does not end, and the test stops it and fails.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::fd::{FromRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tempfile::TempDir;

mod common;

/// The longest time that one run may take. A run that waits for input ends here.
const RUN_LIMIT: Duration = Duration::from_secs(30);

/// Each agent that skim can detect, with its folder in the sandbox home and the
/// name that skim shows.
const AGENTS: &[(&str, &str)] = &[
    (".claude", "Claude Code"),
    (".cursor", "Cursor"),
    (".gemini", "Gemini CLI"),
    (".copilot", "Copilot CLI"),
    (".codex", "Codex CLI"),
    (".config/crush", "Crush"),
    (".kiro", "Kiro"),
];

const VERSION: &str = env!("CARGO_PKG_VERSION");

struct Setup {
    home: TempDir,
}

struct Ran {
    stdout: String,
    stderr: String,
}

impl Setup {
    fn with(agents: &[(&str, &str)]) -> Self {
        let home = TempDir::new().expect("home");
        for (folder, _) in agents {
            fs::create_dir_all(home.path().join(folder)).expect("agent folder");
            // An empty `~/.cursor` does not show Cursor.
            if *folder == ".cursor" {
                fs::write(home.path().join(".cursor/argv.json"), "{}").expect("agent file");
            }
        }
        Self { home }
    }

    fn path(&self, file: &str) -> PathBuf {
        self.home.path().join(file)
    }

    fn json(&self, file: &str) -> Value {
        let text = fs::read_to_string(self.path(file)).expect("file");
        serde_json::from_str(&text).expect("JSON")
    }

    fn write_json(&self, file: &str, value: &Value) {
        fs::write(self.path(file), value.to_string()).expect("file");
    }

    fn command(&self, args: &[&str]) -> std::process::Command {
        let mut command = common::skim_sandboxed_std(self.home.path(), &common::skim_bin());
        command.arg("init").args(args);
        command
    }

    /// Run `skim init` with a terminal on stdin and type nothing. The run must
    /// end by itself with exit code 0.
    fn on_terminal(&self, args: &[&str]) -> Ran {
        let (_keyboard, terminal) = open_pty();
        self.finish(args, Stdio::from(terminal))
    }

    /// Run `skim init` with no terminal and no input.
    fn without_terminal(&self, args: &[&str]) -> Ran {
        self.finish(args, Stdio::null())
    }

    fn finish(&self, args: &[&str], stdin: Stdio) -> Ran {
        let mut child = self
            .command(args)
            .stdin(stdin)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("skim must start");
        let start = Instant::now();
        while child.try_wait().expect("child state").is_none() {
            if start.elapsed() > RUN_LIMIT {
                child.kill().expect("stop the run");
                let output = child.wait_with_output().expect("output");
                panic!(
                    "{args:?} waits for an answer:\n{}",
                    String::from_utf8_lossy(&output.stdout)
                );
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let output = child.wait_with_output().expect("output");
        let ran = Ran {
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        };
        assert!(
            output.status.success(),
            "{args:?}: {}{}",
            ran.stdout,
            ran.stderr
        );
        ran
    }

    /// Run `skim init` and give `answer` on a pipe.
    fn answer(&self, args: &[&str], answer: &str) -> String {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("skim must start");
        let mut stdin = child.stdin.take().expect("stdin");
        stdin.write_all(answer.as_bytes()).expect("answer");
        drop(stdin);
        let output = child.wait_with_output().expect("output");
        assert!(output.status.success(), "{args:?}: {output:?}");
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// Each file and link in the home folder with its content, without the cache.
    fn files(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        let mut found = BTreeMap::new();
        let mut folders = vec![self.home.path().to_path_buf()];
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(&folder).expect("folder") {
                let path = entry.expect("entry").path();
                if path == self.path(".cache") {
                    continue;
                }
                if path.is_symlink() {
                    found.insert(path, Vec::new());
                } else if path.is_dir() {
                    folders.push(path);
                } else {
                    let content = fs::read(&path).expect("file");
                    found.insert(path, content);
                }
            }
        }
        found
    }

    fn allow(&self) -> Vec<String> {
        allow_of(&self.json(".claude/settings.json"))
    }
}

fn allow_of(settings: &Value) -> Vec<String> {
    settings["permissions"]["allow"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.as_str().map(str::to_string))
        .collect()
}

/// Both ends of a new terminal: the side of the person, and the side of skim.
fn open_pty() -> (OwnedFd, OwnedFd) {
    let (mut person, mut program) = (-1, -1);
    // SAFETY: both descriptors are valid out-pointers. The other arguments are
    // optional and null.
    let result = unsafe {
        libc::openpty(
            &mut person,
            &mut program,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(result, 0, "openpty: {}", std::io::Error::last_os_error());
    // SAFETY: openpty succeeded, so each descriptor is open and has no owner.
    unsafe { (OwnedFd::from_raw_fd(person), OwnedFd::from_raw_fd(program)) }
}

/// The line of the closing block for the agent with this name.
fn line_of<'a>(stdout: &'a str, name: &str) -> &'a str {
    let lines: Vec<&str> = stdout
        .lines()
        .filter(|line| line.contains(&format!(" {name}: ")))
        .collect();
    assert_eq!(lines.len(), 1, "one line for {name}:\n{stdout}");
    lines[0]
}

fn is_question(text: &str) -> bool {
    ["Proceed?", "[y/N]", "[Y/n]", "Install PATH", "Grant"]
        .iter()
        .any(|part| text.contains(part))
}

#[test]
fn init_on_a_terminal_asks_nothing_and_sets_up_each_agent() {
    let setup = Setup::with(AGENTS);
    let ran = setup.on_terminal(&[]);

    assert!(!is_question(&ran.stdout), "{}", ran.stdout);
    for (_, name) in AGENTS {
        line_of(&ran.stdout, name);
    }
    assert!(setup.path(".claude/hooks/skim-rewrite.sh").is_file());
    assert!(setup.path(".claude/CLAUDE.md").is_file());
    assert!(setup.path(".kiro/steering/skim.md").is_file());
}

/// What the questions decided before: no allow entries, no wrappers, and one
/// line that names the flag for each.
#[test]
fn init_writes_no_allow_entries_and_no_wrappers_and_names_both_flags() {
    let setup = Setup::with(AGENTS);
    let ran = setup.on_terminal(&[]);

    assert!(setup.allow().is_empty());
    for folder in [".claude", ".copilot", ".codex"] {
        let record = setup.path(folder).join("skim-permissions.json");
        assert!(!record.exists(), "{folder}");
    }
    assert!(!setup.path(".skim/bin").exists());
    let hints: Vec<&str> = ran
        .stdout
        .lines()
        .filter(|line| line.contains("skim init --"))
        .filter(|line| line.contains("--permissions") || line.contains("--wrappers"))
        .collect();
    assert_eq!(hints.len(), 1, "{}", ran.stdout);
    assert!(hints[0].contains("skim init --permissions"), "{}", hints[0]);
    assert!(hints[0].contains("skim init --wrappers"), "{}", hints[0]);
}

#[test]
fn a_terminal_and_no_terminal_give_the_same_result() {
    let (first, second) = (Setup::with(AGENTS), Setup::with(AGENTS));
    let relative = |setup: &Setup, text: &str| {
        let home = setup.home.path();
        let real = home.canonicalize().expect("home");
        text.replace(&real.display().to_string(), "~")
            .replace(&home.display().to_string(), "~")
    };

    let terminal = first.on_terminal(&[]);
    let none = second.without_terminal(&[]);

    assert_eq!(
        relative(&first, &terminal.stdout),
        relative(&second, &none.stdout)
    );
    let names = |setup: &Setup| -> Vec<PathBuf> {
        let home = setup.home.path();
        let files = setup.files().into_keys();
        files
            .map(|path| path.strip_prefix(home).expect("in home").to_path_buf())
            .collect()
    };
    assert_eq!(names(&first), names(&second));
}

/// The end of the output names the change, the copy of the settings file and
/// the command that takes skim out again.
#[test]
fn the_closing_block_names_the_change_the_copy_and_the_undo() {
    let setup = Setup::with(&AGENTS[..1]);
    setup.write_json(".claude/settings.json", &json!({ "theme": "dark" }));

    let ran = setup.on_terminal(&[]);
    let line = line_of(&ran.stdout, "Claude Code");
    assert!(line.contains("hook added"), "{line}");
    assert!(line.contains("settings.json.bak"), "{line}");
    assert!(line.contains("CLAUDE.md"), "{line}");
    assert!(ran.stdout.contains("Undo: skim init --uninstall"));
    let lines = ran.stdout.lines().filter(|line| !line.trim().is_empty());
    assert!(lines.count() <= 4, "a short text:\n{}", ran.stdout);
    assert_eq!(
        setup.json(".claude/settings.json.bak"),
        json!({ "theme": "dark" })
    );

    let again = setup.on_terminal(&[]);
    let line = line_of(&again.stdout, "Claude Code");
    assert!(line.ends_with("no change"), "{line}");
    assert!(!again.stdout.contains("Undo:"), "{}", again.stdout);
}

/// After an update only the version changed, so the text does not say that a
/// hook was added, and the settings file and its first copy stay as they are.
#[test]
fn an_update_names_both_versions_and_keeps_the_first_copy() {
    let setup = Setup::with(&AGENTS[..1]);
    setup.write_json(".claude/settings.json", &json!({ "theme": "dark" }));
    setup.on_terminal(&[]);
    age_hook(&setup);
    let settings = fs::read(setup.path(".claude/settings.json")).expect("settings");

    let ran = setup.on_terminal(&[]);

    let line = line_of(&ran.stdout, "Claude Code");
    let versions = format!("hook updated 0.0.1 to {VERSION}");
    assert!(line.contains(&versions), "{line}");
    assert!(!line.contains("added"), "{line}");
    assert!(!line.contains(".bak"), "no new copy: {line}");
    assert_eq!(
        fs::read(setup.path(".claude/settings.json")).expect("settings"),
        settings
    );
    assert_eq!(
        setup.json(".claude/settings.json.bak"),
        json!({ "theme": "dark" })
    );
}

/// Make the installed Claude Code hook one of version 0.0.1.
fn age_hook(setup: &Setup) {
    let script = setup.path(".claude/hooks/skim-rewrite.sh");
    let text = fs::read_to_string(&script).expect("hook script");
    assert!(text.contains(VERSION));
    fs::write(&script, text.replace(VERSION, "0.0.1")).expect("hook script");
}

/// The hook is in the settings of these agents, but it changes nothing there.
/// The text says so once, and it does not say that skim is active.
#[test]
fn the_text_does_not_claim_an_active_hook_where_commands_stay() {
    let setup = Setup::with(AGENTS);
    let ran = setup.on_terminal(&[]);

    assert!(!ran.stdout.contains("active"), "{}", ran.stdout);
    let note: Vec<&str> = ran
        .stdout
        .lines()
        .filter(|line| line.contains("does not change commands"))
        .collect();
    assert_eq!(note.len(), 1, "{}", ran.stdout);
    for name in ["Cursor", "Gemini CLI", "Copilot CLI", "Codex CLI", "Crush"] {
        assert!(note[0].contains(name), "{name}: {}", note[0]);
    }
    assert!(!note[0].contains("Claude Code"), "{}", note[0]);
}

#[test]
fn a_typed_permissions_flag_lists_the_entries_and_writes_them() {
    let setup = Setup::with(&AGENTS[..1]);
    let own = "Bash(git status:*)";
    let settings = json!({ "permissions": { "allow": [own] } });
    setup.write_json(".claude/settings.json", &settings);

    let ran = setup.on_terminal(&["--permissions"]);

    assert!(!is_question(&ran.stdout), "{}", ran.stdout);
    let allow = setup.allow();
    assert_eq!(allow[0], own);
    assert!(allow.len() > 1, "{allow:?}");
    let (list, block) = ran.stdout.split_once(" Claude Code: ").expect("block");
    assert!(list.contains("settings.json"), "{list}");
    for entry in &allow[1..] {
        assert!(list.contains(entry.as_str()), "{entry}: {list}");
    }
    assert!(block.contains("allow entries"), "{block}");
    assert!(!block.contains("skim init --permissions"), "{block}");
}

#[test]
fn the_broad_tier_and_codex_show_their_warning_and_ask_nothing() {
    let setup = Setup::with(AGENTS);
    let claude = ["--agent", "claude", "--permissions"];
    let ran = setup.on_terminal(&[&claude[..], &["--permissions-tier", "blanket"]].concat());
    assert!(ran.stdout.contains("WARNING"), "{}", ran.stdout);
    assert!(!is_question(&ran.stdout), "{}", ran.stdout);
    assert!(!setup.allow().is_empty());

    let ran = setup.on_terminal(&["--agent", "codex", "--permissions"]);
    assert!(ran.stdout.contains("WARNING"), "{}", ran.stdout);
    assert!(!is_question(&ran.stdout), "{}", ran.stdout);
    assert!(setup.path(".codex/skim-permissions.json").is_file());
}

/// An update changes no allow entry: not an entry of the user, not an entry of
/// skim, and it adds none that is not there. This also holds when the record of
/// skim lists fewer entries than this version writes.
#[test]
fn an_update_changes_no_allow_entry() {
    for seeded in [None, Some("all"), Some("one")] {
        let setup = Setup::with(&AGENTS[..1]);
        let own = ["Bash(git status:*)", "Bash(skim ls:*)", "Read(~/notes/**)"];
        let settings = json!({ "permissions": { "allow": own, "deny": ["Bash(rm:*)"] } });
        setup.write_json(".claude/settings.json", &settings);
        match seeded {
            None => setup.on_terminal(&[]),
            Some(_) => setup.on_terminal(&["--permissions"]),
        };
        if seeded == Some("one") {
            let mut settings = setup.json(".claude/settings.json");
            settings["permissions"]["allow"] = json!([own[0], "Bash(skim df:*)", own[2]]);
            setup.write_json(".claude/settings.json", &settings);
            let mut record = setup.json(".claude/skim-permissions.json");
            record["entries"] = json!(["Bash(skim df:*)"]);
            setup.write_json(".claude/skim-permissions.json", &record);
        }
        age_hook(&setup);
        let before = setup.json(".claude/settings.json")["permissions"].clone();

        let ran = setup.on_terminal(&[]);

        let after = setup.json(".claude/settings.json")["permissions"].clone();
        assert_eq!(after, before, "{seeded:?}:\n{}", ran.stdout);
        let line = line_of(&ran.stdout, "Claude Code");
        assert!(line.contains("hook updated"), "{seeded:?}: {line}");
    }
}

/// An entry that was there before skim wrote its own belongs to the user, so an
/// uninstall leaves it.
#[test]
fn an_entry_that_was_there_first_stays_after_an_uninstall() {
    for tier in ["seed", "mirror"] {
        let setup = Setup::with(&AGENTS[..1]);
        let own = ["Bash(ls:*)", "Bash(git:*)", "Bash(skim ls:*)"];
        let settings = json!({ "permissions": { "allow": own } });
        setup.write_json(".claude/settings.json", &settings);

        // Two runs: the second must not take the entries of the first as its own.
        for _ in 0..2 {
            setup.on_terminal(&["--permissions", "--permissions-tier", tier]);
        }
        assert!(setup.allow().len() > own.len(), "{tier}");
        setup.without_terminal(&["--uninstall", "--yes"]);

        assert_eq!(setup.allow(), own, "{tier}");
    }
}

#[test]
fn uninstall_asks_one_question_for_the_whole_run() {
    let setup = Setup::with(AGENTS);
    setup.on_terminal(&["--permissions", "--wrappers"]);
    let before = setup.files();

    let stdout = setup.answer(&["--uninstall"], "n\n");
    assert_eq!(stdout.matches("Proceed?").count(), 1, "{stdout}");
    assert!(stdout.contains("Cancelled."), "{stdout}");
    let (list, _) = stdout.split_once("Proceed?").expect("question");
    for (_, name) in AGENTS {
        assert!(list.contains(name), "{name}: {list}");
    }
    assert!(
        setup.files() == before,
        "a refused uninstall changed a file"
    );

    let stdout = setup.answer(&["--uninstall"], "y\n");
    assert_eq!(stdout.matches("Proceed?").count(), 1, "{stdout}");
    for (folder, _) in AGENTS {
        let script = setup.path(folder).join("hooks/skim-rewrite.sh");
        assert!(!script.exists(), "{folder}");
    }
    assert!(setup.allow().is_empty());
    assert!(!setup.path(".kiro/steering/skim.md").exists());
    assert!(!setup.path(".skim/bin").exists());

    let stdout = setup.answer(&["--uninstall"], "");
    assert!(!stdout.contains("Proceed?"), "nothing is left:\n{stdout}");
}

/// A question that lists nothing would be a surprise, and so would a removal
/// that the list does not name.
#[test]
fn uninstall_lists_the_wrappers_and_each_file() {
    let setup = Setup::with(&AGENTS[..1]);
    setup.on_terminal(&["--wrappers"]);

    let stdout = setup.answer(&["--uninstall"], "n\n");

    for part in ["hook", "CLAUDE.md", "PATH wrappers"] {
        assert!(stdout.contains(part), "{part}: {stdout}");
    }
}

#[test]
fn wrappers_are_installed_once_for_the_whole_run() {
    let setup = Setup::with(AGENTS);
    let ran = setup.on_terminal(&["--wrappers"]);
    assert_eq!(ran.stdout.matches("Wrappers:").count(), 1, "{}", ran.stdout);
    assert!(!ran.stdout.contains("skim init --wrappers"));
    assert!(link_count(&setup.path(".skim/bin")) > 0);
    // The next plain run leaves them, and does not offer what is there.
    let ran = setup.on_terminal(&[]);
    assert!(link_count(&setup.path(".skim/bin")) > 0);
    assert!(!ran.stdout.contains("skim init --wrappers"));
}

fn link_count(folder: &Path) -> usize {
    let entries = fs::read_dir(folder).expect("wrappers");
    entries
        .filter(|entry| entry.as_ref().is_ok_and(|entry| entry.path().is_symlink()))
        .count()
}

/// An error ends the setup of one agent. The text still names each file that
/// skim changed before the error, so the user knows what to undo.
#[test]
fn a_failed_run_still_names_what_it_changed() {
    let setup = Setup::with(&[(".claude", "Claude Code"), (".kiro", "Kiro")]);
    fs::write(setup.path(".claude/settings.json"), "not JSON").expect("file");

    let output = setup.command(&[]).output().expect("skim must run");
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert_eq!(output.status.code(), Some(1), "{stdout}");
    assert!(line_of(&stdout, "Kiro").contains("instructions added"));
    let line = line_of(&stdout, "Claude Code");
    for part in ["not complete", "hook added"] {
        assert!(line.contains(part), "{part}: {line}");
    }
    assert!(stdout.contains("Undo: skim init --uninstall"), "{stdout}");
    assert!(!output.stderr.is_empty(), "the cause must show");
}

#[test]
fn failed_wrappers_do_not_hide_the_result_of_the_agents() {
    let setup = Setup::with(&AGENTS[..1]);
    fs::write(setup.path(".skim"), "not a folder").expect("file");

    let output = setup
        .command(&["--wrappers"])
        .output()
        .expect("skim must run");
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert_eq!(output.status.code(), Some(1), "{stdout}");
    assert!(line_of(&stdout, "Claude Code").contains("hook added"));
}

/// Skim leaves a file alone that leads outside the project. An uninstall with
/// no other work says so, and does not only say that nothing is there.
#[test]
fn an_uninstall_with_no_work_names_the_file_that_it_leaves() {
    let setup = Setup::with(&AGENTS[..1]);
    let project = setup.path("project");
    fs::create_dir_all(project.join(".claude")).expect("project");
    fs::write(setup.path("outside.md"), "text").expect("file");
    std::os::unix::fs::symlink(setup.path("outside.md"), project.join("CLAUDE.md")).expect("link");

    let output = setup
        .command(&["--uninstall", "--project", "--agent", "claude-code"])
        .current_dir(&project)
        .output()
        .expect("skim must run");
    let stdout = String::from_utf8_lossy(&output.stdout);

    assert!(output.status.success(), "{stdout}");
    assert!(
        stdout.contains("CLAUDE.md leads outside this project folder"),
        "{stdout}"
    );
    assert!(stdout.contains("Nothing to uninstall"), "{stdout}");
}

/// The user took the entries out by hand. The uninstall must drop its record,
/// or a later one asks again and removes an entry that the user adds then.
#[test]
fn an_uninstall_drops_a_record_that_matches_nothing() {
    let setup = Setup::with(&AGENTS[..1]);
    setup.on_terminal(&["--permissions"]);
    let own = json!({ "permissions": { "allow": [] } });
    setup.write_json(".claude/settings.json", &own);
    setup.answer(&["--uninstall"], "y\n");

    let stdout = setup.answer(&["--uninstall"], "");
    assert!(stdout.contains("Nothing to uninstall"), "{stdout}");

    let own = json!({ "permissions": { "allow": ["Bash(skim ls:*)"] } });
    setup.write_json(".claude/settings.json", &own);
    setup.without_terminal(&["--uninstall", "--yes"]);
    assert_eq!(setup.allow(), ["Bash(skim ls:*)"]);
}

#[test]
fn a_mirror_run_with_nothing_to_mirror_says_so() {
    let setup = Setup::with(&AGENTS[..1]);
    let ran = setup.on_terminal(&["--permissions", "--permissions-tier", "mirror"]);
    assert!(
        ran.stdout.contains("no new allow entries to mirror"),
        "{}",
        ran.stdout
    );
    assert!(!setup.path(".claude/skim-permissions.json").exists());
}

/// Run a command in the project folder of `setup` and give its output.
fn in_project(setup: &Setup, args: &[&str], answer: &str) -> String {
    let mut child = setup
        .command(args)
        .current_dir(setup.path("project"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("skim must start");
    let mut stdin = child.stdin.take().expect("stdin");
    stdin.write_all(answer.as_bytes()).expect("answer");
    drop(stdin);
    let output = child.wait_with_output().expect("output");
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn the_uninstall_list_names_the_old_cursor_rules_file() {
    let setup = Setup::with(AGENTS);
    fs::create_dir_all(setup.path("project/.cursor")).expect("project");
    in_project(&setup, &["--project", "--agent", "cursor"], "");
    let block = "mine\n\n<!-- skim-start v1.0.0 -->\nold\n<!-- skim-end -->\n";
    fs::write(setup.path("project/.cursorrules"), block).expect("file");

    let uninstall = ["--uninstall", "--project", "--agent", "cursor"];
    for (extra, answer) in [(None, "n\n"), (Some("--dry-run"), "")] {
        let args: Vec<&str> = uninstall.into_iter().chain(extra).collect();
        let stdout = in_project(&setup, &args, answer);
        assert!(stdout.contains(".cursorrules"), "{args:?}: {stdout}");
        assert_eq!(
            fs::read_to_string(setup.path("project/.cursorrules")).expect("file"),
            block
        );
    }
}

/// Codex still reads the shared file, so nothing goes and nothing is asked.
#[test]
fn the_uninstall_list_leaves_out_a_file_that_another_agent_uses() {
    let setup = Setup::with(AGENTS);
    fs::create_dir_all(setup.path("project/.codex")).expect("project");
    fs::create_dir_all(setup.path("project/.crush")).expect("project");
    in_project(&setup, &["--project", "--agent", "codex"], "");
    let before = fs::read(setup.path("project/AGENTS.md")).expect("file");

    let stdout = in_project(
        &setup,
        &["--uninstall", "--project", "--agent", "crush"],
        "",
    );

    assert!(!stdout.contains("Proceed?"), "{stdout}");
    assert!(stdout.contains("Codex CLI still uses it"), "{stdout}");
    let after = fs::read(setup.path("project/AGENTS.md")).expect("file");
    assert_eq!(after, before);
}

/// The wrappers serve the agents that are still set up.
#[test]
fn an_uninstall_of_an_agent_without_skim_keeps_the_wrappers() {
    let setup = Setup::with(&[(".claude", "Claude Code"), (".gemini", "Gemini CLI")]);
    setup.on_terminal(&["--agent", "claude-code", "--wrappers"]);
    let links = link_count(&setup.path(".skim/bin"));

    for extra in ["--yes", "--dry-run"] {
        let ran = setup.without_terminal(&["--uninstall", "--agent", "gemini", extra]);
        assert!(
            ran.stdout.contains("Nothing to uninstall"),
            "{}",
            ran.stdout
        );
        assert!(!ran.stdout.contains("rappers"), "{}", ran.stdout);
    }
    assert_eq!(link_count(&setup.path(".skim/bin")), links);
}

#[test]
fn wrappers_that_stay_after_a_failed_uninstall_are_named() {
    let setup = Setup::with(&[(".claude", "Claude Code"), (".codex", "Codex CLI")]);
    setup.on_terminal(&["--wrappers"]);
    let script = setup.path(".claude/hooks/skim-rewrite.sh");
    let changed = fs::read_to_string(&script).expect("script") + "# mine\n";
    fs::write(&script, changed).expect("script");

    for agent in [None, Some(["--agent", "claude-code"])] {
        let args = ["--uninstall", "--yes"].into_iter();
        let args: Vec<&str> = args.chain(agent.into_iter().flatten()).collect();
        let output = setup.command(&args).output().expect("skim must run");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{stderr}");
        assert!(
            stderr.contains("did not remove the PATH wrappers"),
            "{stderr}"
        );
        assert!(link_count(&setup.path(".skim/bin")) > 0);
    }
}

#[test]
fn a_run_with_two_errors_shows_both() {
    let setup = Setup::with(&[(".claude", "Claude Code"), (".kiro", "Kiro")]);
    fs::write(setup.path(".claude/settings.json"), "not JSON").expect("file");
    fs::write(setup.path(".skim"), "not a folder").expect("file");

    let output = setup.command(&["--wrappers"]).output().expect("skim");
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert_eq!(output.status.code(), Some(1), "{stderr}");
    assert!(stderr.contains("settings.json"), "{stderr}");
    assert!(stderr.contains("wrappers"), "{stderr}");
}

/// A plain `skim init --permissions` leaves Codex out, so the text names the
/// command that does not.
#[test]
fn the_hint_for_codex_names_the_agent() {
    let setup = Setup::with(&[(".codex", "Codex CLI")]);
    let ran = setup.on_terminal(&["--agent", "codex"]);
    assert!(
        ran.stdout
            .contains("Optional: skim init --agent codex --permissions"),
        "{}",
        ran.stdout
    );
}
