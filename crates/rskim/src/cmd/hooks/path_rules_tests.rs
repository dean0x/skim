use super::super::user_rules::{UserRules, Verdict, split_words};
use super::*;

/// A temp tree: `home/` and `project/` with a few files, and the project as the
/// folder of the command.
struct Tree {
    root: tempfile::TempDir,
}

impl Tree {
    fn new() -> Self {
        let tree = Self {
            root: tempfile::tempdir().unwrap(),
        };
        for file in [
            "home/keys/id.txt",
            "project/private.txt",
            "project/public.txt",
            "project/closed/key.json",
            "project/src/a.ts",
        ] {
            let path = tree.path(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x\n").unwrap();
        }
        tree
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.path().canonicalize().unwrap().join(relative)
    }

    fn may_match(&self, rule: &str, command: &str) -> bool {
        let mut rules = PathRules::default();
        rules.add_deny(rule).expect("the rule has an end");
        rules.folders = PathFolders {
            cwd: Some(self.path("project")),
            home: Some(self.path("home")),
            sources: vec![self.path("project")],
        };
        rules.may_match(&split_words(command).expect("the command has an end"))
    }

    fn assert_all(&self, rule: &str, expected: bool, commands: &[&str]) {
        for command in commands {
            assert_eq!(
                self.may_match(rule, command),
                expected,
                "{rule} / {command}"
            );
        }
    }
}

#[test]
fn each_file_command_is_checked() {
    let tree = Tree::new();
    for command in PATH_COMMANDS {
        let command = command.join(" ");
        let denied = format!("{command} x ./private.txt");
        let allowed = format!("{command} x ./public.txt");
        assert!(tree.may_match("Read(./private.txt)", &denied), "{denied}");
        assert!(
            !tree.may_match("Read(./private.txt)", &allowed),
            "{allowed}"
        );
    }
    tree.assert_all(
        "Read(./private.txt)",
        false,
        &[
            "tree private.txt",
            "git show HEAD:private.txt",
            "eslint private.txt",
        ],
    );
}

#[test]
fn each_form_of_a_rule_path_matches() {
    let tree = Tree::new();
    let absolute = format!("Read(/{})", tree.path("project/private.txt").display());
    for rule in [
        "Read(private.txt)",
        "Read(./private.txt)",
        "Read(/private.txt)",
        "Read(**/private.txt)",
        "Read(//**/private.txt)",
        "Read(private.*)",
        "Read(PRIVATE.txt)",
        "Read(**)",
        "Read(./**)",
        " Read( private.txt ) ",
        absolute.as_str(),
    ] {
        tree.assert_all(rule, true, &["head private.txt", "head src/../private.txt"]);
    }
    tree.assert_all("Read(~/keys/*)", true, &["head ../home/keys/id.txt"]);
    for rule in [
        "Read",
        "Read(*)",
        "Read(!private.txt)",
        "Read(other.txt)",
        "Read(rivate.txt)",
        "Edit(private.txt)",
        "Grep(private.txt)",
        "Bash(private.txt)",
    ] {
        tree.assert_all(rule, false, &["head private.txt"]);
    }
}

#[test]
fn each_way_to_name_a_file_matches() {
    let tree = Tree::new();
    let absolute = format!("wc -l {}", tree.path("project/private.txt").display());
    tree.assert_all(
        "Read(./private.txt)",
        true,
        &[
            absolute.as_str(),
            "head PRIVATE.TXT",
            "head \"private.txt\"",
            "head pri\\vate.txt",
            "head public.txt private.txt",
            "A=1 head private.txt 2>&1",
            "ls && head private.txt",
            "head private.txt | cat",
            "git diff HEAD -- private.txt",
            "grep x --file=private.txt public.txt",
            "grep -fprivate.txt public.txt",
            "grep -f private.txt public.txt",
            "rg x -g private.txt",
            "find . -path ./private.txt",
            "cd src && head ../private.txt",
            "cd src; cd ..; head private.txt",
            "command cd src && head ../private.txt",
            "wc -l ~/../project/private.txt",
            "cd ~/keys && head ../../project/private.txt",
        ],
    );
}

#[test]
fn a_folder_rule_matches_the_folder_and_its_files() {
    let tree = Tree::new();
    for rule in ["Read(./closed/**)", "Read(closed)", "Read(closed/)"] {
        tree.assert_all(
            rule,
            true,
            &[
                "ls closed",
                "grep -rn x closed/",
                "head closed/key.json",
                "head closed/absent.json",
                "head closed/*.json",
                "find . -path \"./closed/*\"",
                "cd closed && ls",
                "cd closed && rg x",
            ],
        );
        tree.assert_all(rule, false, &["ls", "ls src", "rg x", "grep -rn x ."]);
    }
}

/// The host searches the current folder when a command names none.
#[test]
fn a_rule_for_the_current_folder_matches_a_command_without_a_path() {
    let tree = Tree::new();
    let rule = format!("Read(/{}/**)", tree.path("project").display());
    tree.assert_all(&rule, true, &["ls", "ls -la", "rg x", "find", "grep -r x"]);
}

/// A search pattern or a glob without a folder names no denied path.
#[test]
fn a_search_pattern_and_a_glob_are_not_paths() {
    let tree = Tree::new();
    tree.assert_all(
        "Read(private.*)",
        false,
        &[
            "grep private.txt public.txt",
            "grep -rn \"private.*x\" src",
            "grep -n \"end$\" public.txt",
            "rg -n private.txt src",
            "wc -l pub*.txt",
            "find . -name \"*.txt\"",
        ],
    );
}

#[test]
fn a_path_that_only_the_shell_knows_matches() {
    let tree = Tree::new();
    let commands = [
        "head $F",
        "head \"$PWD/public.txt\"",
        "head ${F}",
        "head ~other/x",
        "command cd src && ls",
        "cd $D && ls",
        "cd - && ls",
        "cd && ls",
        "pushd src && ls",
    ];
    tree.assert_all("Read(./private.txt)", true, &commands);
    assert!(!PathRules::default().may_match(&split_words("head $F").unwrap()));
    tree.assert_all(
        "Read(./private.txt)",
        false,
        &[
            "cd $D && git status",
            "head '$F'",
            "head '~/x'",
            "head ~/x",
            "ls ~",
            "grep -rn cd src",
            "git diff HEAD@{1}",
            "grep -rn x --include=*.{ts,js} src",
        ],
    );
}

#[test]
fn a_command_or_a_rule_list_above_a_bound_matches() {
    let tree = Tree::new();
    let at_bound = format!("wc{}", " a".repeat(MAX_FILE_WORDS));
    tree.assert_all("Read(b)", false, &[&at_bound]);
    tree.assert_all("Read(b)", true, &[&format!("{at_bound} a")]);

    let mut rules = PathRules::default();
    for _ in 0..MAX_PATH_RULES {
        rules.add_deny("Read(b)").expect("below the bound");
    }
    assert_eq!(rules.add_deny("Read(b)"), None);
    assert_eq!(PathRules::default().add_deny("Read(b"), None);
}

#[cfg(unix)]
#[test]
fn a_link_matches_with_its_name_and_its_target() {
    use std::os::unix::fs::symlink;

    let tree = Tree::new();
    symlink("private.txt", tree.path("project/link.txt")).unwrap();
    symlink(tree.path("home/keys"), tree.path("project/linked")).unwrap();
    symlink(tree.path("home"), tree.path("alias")).unwrap();

    tree.assert_all("Read(private.txt)", true, &["head link.txt"]);
    tree.assert_all("Read(link.txt)", true, &["head link.txt"]);
    tree.assert_all("Read(link.txt)", false, &["head private.txt"]);
    tree.assert_all("Read(~/keys/**)", true, &["ls linked", "wc linked/id.txt"]);

    // The rule goes through a link, the command names the real folder.
    let rule = format!("Read(/{}/**)", tree.path("alias/keys").display());
    tree.assert_all(&rule, true, &["ls ../home/keys", "wc ../home/keys/id.txt"]);
    let rule = format!("Read(/{}/keys/id.*)", tree.path("alias").display());
    tree.assert_all(&rule, true, &["wc ../home/keys/id.txt"]);
}

/// The rules reach the verdict through the settings, as deny rules only.
#[test]
fn a_path_rule_in_the_settings_asks_for_a_file_command() {
    let tree = Tree::new();
    for (key, expected) in [("deny", Verdict::Ask), ("ask", Verdict::Clear)] {
        let file = tree.path("settings.json");
        let text = format!(r#"{{"permissions":{{"{key}":["Read(./private.txt)"]}}}}"#);
        std::fs::write(&file, text).unwrap();
        let mut rules = UserRules::default();
        rules.add_settings_file(&file, "Bash");
        rules.set_folders(PathFolders {
            cwd: Some(tree.path("project")),
            ..PathFolders::default()
        });
        assert_eq!(rules.verdict("head private.txt"), expected, "{key}");
        assert_eq!(rules.verdict("head public.txt"), Verdict::Clear, "{key}");
    }
}
