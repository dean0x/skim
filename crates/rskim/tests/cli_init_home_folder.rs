//! `skim init` in the home folder, where the project folder of an agent and its
//! global folder are the same folder.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use tempfile::TempDir;

mod common;

struct Agent {
    flag: &'static str,
    name: &'static str,
    folder: &'static str,
    /// The instruction file in the global folder, and the one of a project.
    global_file: &'static str,
    project_file: &'static str,
}

/// Each agent that gets a hook.
const HOOK_AGENTS: &[Agent] = &[
    Agent {
        flag: "claude",
        name: "Claude Code",
        folder: ".claude",
        global_file: ".claude/CLAUDE.md",
        project_file: "CLAUDE.md",
    },
    Agent {
        flag: "codex",
        name: "Codex CLI",
        folder: ".codex",
        global_file: ".codex/AGENTS.md",
        project_file: "AGENTS.md",
    },
    Agent {
        flag: "gemini",
        name: "Gemini CLI",
        folder: ".gemini",
        global_file: ".gemini/GEMINI.md",
        project_file: "GEMINI.md",
    },
];

const WARNING: &str = "skim hook is also installed";
const BLOCK: &str = "<!-- skim-start";

struct Home {
    root: TempDir,
    /// A real path, with no link in it.
    path: PathBuf,
}

struct Ran {
    is_success: bool,
    stdout: String,
    stderr: String,
}

type Files = BTreeMap<PathBuf, Vec<u8>>;

impl Home {
    fn new() -> Self {
        let root = TempDir::new().expect("scratch folder");
        let path = root.path().canonicalize().expect("real path").join("home");
        for agent in HOOK_AGENTS {
            fs::create_dir_all(path.join(agent.folder)).expect("agent folder");
        }
        Self { root, path }
    }

    /// A folder beside the home folder.
    fn project(&self) -> PathBuf {
        let project = self.root.path().join("project");
        fs::create_dir_all(&project).expect("project");
        project
    }

    fn link(&self) -> PathBuf {
        let link = self.root.path().join("link");
        symlink(&self.path, &link).expect("link");
        link
    }

    fn init(&self, args: &[&str]) -> String {
        init(&self.path, &self.path, args)
    }

    /// Put a skim block into the instruction files of the home folder, as
    /// `skim init --project` did there in 3.15.0. Keep a line of the user.
    fn add_project_instructions(&self) {
        let project = self.project();
        init(&self.path, &project, &["--project"]);
        for agent in HOOK_AGENTS {
            let block = fs::read_to_string(project.join(agent.project_file)).expect("block");
            assert!(block.contains(BLOCK), "{}: {block}", agent.name);
            fs::write(
                self.path.join(agent.project_file),
                format!("my own rule\n\n{block}"),
            )
            .expect("instructions");
        }
    }

    /// Each file in the home folder, without the cache.
    fn files(&self) -> Files {
        fn walk(folder: &Path, files: &mut Files) {
            for entry in fs::read_dir(folder).expect("folder") {
                let path = entry.expect("entry").path();
                if path.ends_with(".cache") {
                    continue;
                }
                if path.is_dir() {
                    walk(&path, files);
                } else {
                    let content = fs::read(&path).expect("file");
                    files.insert(path, content);
                }
            }
        }
        let mut files = Files::new();
        walk(&self.path, &mut files);
        files
    }
}

fn run(home: &Path, cwd: &Path, args: &[&str], answer: &str) -> Ran {
    let output = common::skim_sandboxed(home)
        .arg("init")
        .args(args)
        .current_dir(cwd)
        .write_stdin(answer)
        .output()
        .expect("skim must start");
    Ran {
        is_success: output.status.success(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

fn init(home: &Path, cwd: &Path, args: &[&str]) -> String {
    let ran = run(home, cwd, args, "");
    assert!(ran.is_success, "{args:?}: {}{}", ran.stdout, ran.stderr);
    ran.stdout
}

/// Install each hook, then check that a later run in `cwd` does not tell the
/// user to remove it. `--force` stops the early end of a current install.
fn check_no_warning(home: &Path, cwd: &Path) {
    for agent in HOOK_AGENTS {
        init(home, home, &["--agent", agent.flag]);
        for last in [&["--force", "--dry-run"][..], &["--force"]] {
            let args = [&["--agent", agent.flag][..], last].concat();
            let stdout = init(home, cwd, &args);
            assert!(!stdout.contains(WARNING), "{args:?}:\n{stdout}");
        }
    }
}

#[test]
fn the_home_folder_gives_no_warning_about_a_second_hook() {
    let home = Home::new();
    check_no_warning(&home.path, &home.path);
}

#[test]
fn a_link_to_the_home_folder_gives_no_warning_about_a_second_hook() {
    let home = Home::new();
    // HOME has the link, and the current folder has the real path.
    check_no_warning(&home.link(), &home.path);
}

#[test]
fn a_project_folder_that_links_to_the_global_folder_gives_no_warning() {
    let home = Home::new();
    let project = home.project();
    for agent in HOOK_AGENTS {
        symlink(home.path.join(agent.folder), project.join(agent.folder)).expect("link");
    }
    check_no_warning(&home.path, &project);
}

#[test]
fn two_different_folders_still_give_the_warning() {
    let home = Home::new();
    let project = home.project();
    for agent in HOOK_AGENTS {
        home.init(&["--agent", agent.flag]);
        let stdout = init(&home.path, &project, &["--agent", agent.flag, "--project"]);
        assert!(
            stdout.contains(&format!("{WARNING} globally"))
                && stdout.contains("--global --uninstall"),
            "{}:\n{stdout}",
            agent.name
        );

        let args = ["--agent", agent.flag, "--force", "--dry-run"];
        let stdout = init(&home.path, &project, &args);
        assert!(
            stdout.contains(&format!("{WARNING} in project"))
                && stdout.contains("--project --uninstall"),
            "{}:\n{stdout}",
            agent.name
        );
    }
}

/// Check that a project install in `cwd` stops and changes nothing.
fn check_project_install_stops(home: &Home, home_var: &Path, cwd: &Path) {
    let before = home.files();
    for last in [&[][..], &["--dry-run"], &["--force"]] {
        let args = [&["--project"][..], last].concat();
        let ran = run(home_var, cwd, &args, "");
        assert!(!ran.is_success, "{args:?}: {}", ran.stdout);
        assert_eq!(ran.stdout, "", "{args:?}");
        for agent in HOOK_AGENTS {
            assert!(ran.stderr.contains(agent.name), "{args:?}: {}", ran.stderr);
        }
        assert!(ran.stderr.contains("`skim init`"), "{}", ran.stderr);
        assert!(home.files() == before, "{args:?} changed a file");
    }
    for agent in HOOK_AGENTS {
        let ran = run(home_var, cwd, &["--project", "--agent", agent.flag], "");
        assert!(!ran.is_success, "{}: {}", agent.name, ran.stdout);
        assert!(ran.stderr.contains(agent.name), "{}", ran.stderr);
        assert!(home.files() == before, "{} changed a file", agent.name);
    }
}

#[test]
fn a_project_install_in_the_home_folder_stops_before_the_first_write() {
    let home = Home::new();
    check_project_install_stops(&home, &home.path, &home.path);
    home.init(&[]);
    check_project_install_stops(&home, &home.path, &home.path);
}

#[test]
fn a_project_install_stops_when_a_link_leads_to_the_global_folder() {
    let home = Home::new();
    check_project_install_stops(&home, &home.link(), &home.path);

    let project = home.project();
    for agent in HOOK_AGENTS {
        symlink(home.path.join(agent.folder), project.join(agent.folder)).expect("link");
    }
    check_project_install_stops(&home, &home.path, &project);
    for agent in HOOK_AGENTS {
        assert!(!project.join(agent.project_file).exists(), "{}", agent.name);
    }
}

#[test]
fn a_project_install_stops_when_the_agent_folder_does_not_exist_yet() {
    let home = Home::new();
    fs::remove_dir(home.path.join(".claude")).expect("agent folder");
    let ran = run(
        &home.path,
        &home.path,
        &["--project", "--agent", "claude"],
        "",
    );
    assert!(!ran.is_success, "{}", ran.stdout);
    assert!(!home.path.join(".claude").exists());
    assert!(!home.path.join("CLAUDE.md").exists());
}

/// The global folder of Cursor is not `~/.cursor`, so its project setup in the
/// home folder is a real second scope.
#[test]
fn an_agent_with_two_different_folders_installs_when_the_user_names_it() {
    let home = Home::new();
    let cursor = home.path.join(".config/Cursor");
    fs::create_dir_all(&cursor).expect("Cursor folder");
    let run_with_cursor = |args: &[&str]| {
        common::skim_sandboxed(&home.path)
            .arg("init")
            .args(args)
            .env("CURSOR_CONFIG_DIR", &cursor)
            .current_dir(&home.path)
            .output()
            .expect("skim must start")
    };

    let output = run_with_cursor(&["--project"]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        stderr.contains("Claude Code") && !stderr.contains("Cursor"),
        "{stderr}"
    );
    let rules = home.path.join(".cursor/rules/skim.mdc");
    assert!(!rules.exists());

    let output = run_with_cursor(&["--project", "--agent", "cursor"]);
    assert!(output.status.success(), "{output:?}");
    assert!(rules.exists());
}

/// Copilot and Crush get no hook. Their project setup in the home folder is one
/// instruction file, and it is not a global one.
#[test]
fn an_agent_without_a_hook_installs_in_the_home_folder() {
    for (agent, folder, global, project) in [
        (
            "copilot",
            ".github",
            ".copilot/copilot-instructions.md",
            ".github/copilot-instructions.md",
        ),
        ("crush", ".crush", ".crush/AGENTS.md", "AGENTS.md"),
    ] {
        let home = Home::new();
        fs::create_dir_all(home.path.join(folder)).expect("agent folder");
        let skim = |args: &[&str]| {
            common::skim_sandboxed(&home.path)
                .env_remove("COPILOT_CONFIG_DIR")
                .args(["init", "--project", "--agent", agent])
                .args(args)
                .current_dir(&home.path)
                .output()
                .expect("skim must start")
        };
        let before = home.files();

        let dry_run = skim(&["--dry-run"]);
        assert!(dry_run.status.success(), "{agent}: {dry_run:?}");
        assert!(home.files() == before, "{agent}: a dry run changed a file");

        let output = skim(&[]);
        assert!(output.status.success(), "{agent}: {output:?}");
        let text = fs::read_to_string(home.path.join(project)).expect("instructions");
        assert!(text.contains(BLOCK), "{agent}: {text}");
        assert!(!home.path.join(global).exists(), "{agent}");

        if agent == "copilot" {
            // The remedy for an old block is the command that worked here.
            let old = text.replace(env!("CARGO_PKG_VERSION"), "3.0.0");
            fs::write(home.path.join(project), old).expect("stale");
            let doctor = common::skim_sandboxed(&home.path)
                .env_remove("COPILOT_CONFIG_DIR")
                .arg("doctor")
                .output()
                .expect("skim must start");
            let report = String::from_utf8_lossy(&doctor.stdout);
            assert!(
                report.contains("`skim init --project --agent copilot"),
                "{report}"
            );
        }

        let output = skim(&["--uninstall", "--yes"]);
        assert!(output.status.success(), "{agent}: {output:?}");
        assert!(home.files() == before, "{agent}: the uninstall left a file");
    }
}

/// With this folder, the project file of Copilot is its global file.
#[test]
fn a_project_install_stops_when_its_instruction_file_is_global() {
    let home = Home::new();
    let folder = home.path.join(".github");
    fs::create_dir_all(&folder).expect("agent folder");
    let output = common::skim_sandboxed(&home.path)
        .env("COPILOT_CONFIG_DIR", &folder)
        .args(["init", "--project", "--agent", "copilot"])
        .current_dir(&home.path)
        .output()
        .expect("skim must start");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{output:?}");
    assert!(
        stderr.contains("the global setup of Copilot CLI"),
        "{stderr}"
    );
    assert!(!folder.join("copilot-instructions.md").exists());
}

#[test]
fn a_project_uninstall_in_the_home_folder_removes_only_the_project_instructions() {
    let home = Home::new();
    home.init(&[]);
    let installed = home.files();
    home.add_project_instructions();
    let before = home.files();

    let check_text = |stdout: &str| {
        for agent in HOOK_AGENTS {
            assert!(
                stdout.contains(&format!("{}: the hook is global", agent.name)),
                "{stdout}"
            );
            assert!(stdout.contains(agent.project_file), "{stdout}");
            assert!(!stdout.contains(agent.global_file), "{stdout}");
        }
        assert!(stdout.contains("skim init --uninstall"), "{stdout}");
        for wrong in ["hook entry", "hook registration", "skim-rewrite.sh"] {
            assert!(!stdout.contains(wrong), "{stdout}");
        }
    };

    check_text(&home.init(&["--project", "--uninstall", "--dry-run"]));
    assert!(home.files() == before, "a dry run changed a file");

    let asked = run(&home.path, &home.path, &["--project", "--uninstall"], "y\n");
    assert!(asked.is_success, "{}", asked.stderr);
    check_text(&asked.stdout);

    let mut after = home.files();
    for agent in HOOK_AGENTS {
        let own = after
            .remove(&home.path.join(agent.project_file))
            .expect("the file of the user stays");
        assert_eq!(String::from_utf8_lossy(&own).trim(), "my own rule");
    }
    assert!(after == installed, "the global setup changed");

    // Nothing is left to do, and the hook still stays.
    let again = home.init(&["--project", "--uninstall", "--yes"]);
    assert!(again.contains("the hook is global"), "{again}");
    assert!(!again.contains("hook not found"), "{again}");
}

#[test]
fn the_uninstall_question_says_that_the_hook_stays() {
    let home = Home::new();
    home.init(&[]);
    home.add_project_instructions();
    let before = home.files();
    let args = ["--project", "--uninstall"];
    let ran = run(&home.path, &home.path, &args, "n\n");
    let question = ran.stdout.split("Proceed?").next().expect("list");
    for agent in HOOK_AGENTS {
        let line = format!(
            "{}: Remove guidance from {}; Keep the global hook",
            agent.name, agent.project_file
        );
        assert!(question.contains(&line), "{}", ran.stdout);
    }
    assert!(home.files() == before, "the answer no changed a file");
}

#[test]
fn a_project_uninstall_keeps_a_global_file_that_the_project_file_links_to() {
    let home = Home::new();
    home.init(&[]);
    for agent in HOOK_AGENTS {
        symlink(agent.global_file, home.path.join(agent.project_file)).expect("link");
    }
    let before = home.files();
    for last in ["--dry-run", "--yes"] {
        let stdout = home.init(&["--project", "--uninstall", last]);
        for agent in HOOK_AGENTS {
            let note = format!("kept guidance in {}", agent.global_file);
            assert!(stdout.contains(&note), "{last}: {stdout}");
        }
        assert!(!stdout.contains("emove guidance"), "{last}: {stdout}");
        assert!(home.files() == before, "{last} changed the global setup");
    }
}

#[test]
fn a_project_uninstall_names_a_global_hook_that_is_damaged() {
    let home = Home::new();
    home.init(&[]);
    let settings = home.path.join(".claude/settings.json");
    for damaged in ["{}", "{ not JSON"] {
        fs::write(&settings, damaged).expect("settings");
        let args = ["--project", "--uninstall", "--yes", "--agent", "claude"];
        let stdout = home.init(&args);
        assert!(stdout.contains("the hook is global"), "{damaged}: {stdout}");
        assert_eq!(fs::read_to_string(&settings).expect("settings"), damaged);
    }
}

/// The command that `skim doctor` names must work in the home folder.
#[test]
fn doctor_names_a_command_that_removes_old_project_instructions() {
    let home = Home::new();
    home.init(&[]);
    home.add_project_instructions();
    for agent in HOOK_AGENTS {
        let file = home.path.join(agent.project_file);
        let text = fs::read_to_string(&file).expect("instructions");
        let current = format!("{BLOCK} v{}", env!("CARGO_PKG_VERSION"));
        assert!(text.contains(&current), "{text}");
        fs::write(&file, text.replace(&current, &format!("{BLOCK} v3.0.0"))).expect("stale");
    }
    let doctor = || {
        let output = common::skim_sandboxed(&home.path)
            .arg("doctor")
            .output()
            .expect("skim must start");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };

    let report = doctor();
    assert!(!report.contains("skim init --project --agent"), "{report}");
    let commands: Vec<Vec<&str>> = report
        .split('`')
        .filter_map(|text| text.strip_prefix("skim init --project --uninstall"))
        .map(|rest| rest.split_whitespace().collect())
        .collect();
    assert_eq!(commands.len(), HOOK_AGENTS.len(), "{report}");
    for agent in commands {
        let args = [&["--project", "--uninstall", "--yes"][..], &agent].concat();
        home.init(&args);
    }
    let report = doctor();
    assert!(!report.contains("stale"), "{report}");
}

/// Codex and Crush read one `AGENTS.md`. The global hook of Codex does not show
/// that a project setup still uses the file.
#[test]
fn a_project_uninstall_in_the_home_folder_cleans_a_file_that_two_agents_read() {
    let home = Home::new();
    fs::create_dir(home.path.join(".crush")).expect("Crush folder");
    home.init(&[]);
    home.add_project_instructions();

    home.init(&["--project", "--uninstall", "--yes"]);
    let text = fs::read_to_string(home.path.join("AGENTS.md")).expect("AGENTS.md");
    assert_eq!(text.trim(), "my own rule");
}

#[test]
fn a_project_uninstall_through_a_link_keeps_the_global_hook() {
    let home = Home::new();
    home.init(&[]);
    let installed = home.files();
    init(
        &home.link(),
        &home.path,
        &["--project", "--uninstall", "--yes"],
    );
    assert!(home.files() == installed, "the global setup changed");
}

#[test]
fn a_global_uninstall_removes_the_hook_and_the_global_instructions() {
    let home = Home::new();
    home.init(&[]);
    for agent in HOOK_AGENTS {
        let text = fs::read_to_string(home.path.join(agent.global_file)).expect("instructions");
        assert!(text.contains(BLOCK), "{}", agent.name);
    }

    home.init(&["--uninstall", "--yes"]);
    for (file, content) in home.files() {
        let text = String::from_utf8_lossy(&content);
        assert!(!text.contains("skim"), "{}: {text}", file.display());
    }
}
