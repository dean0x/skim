use super::*;
use crate::cmd::hooks::user_rules::Verdict;

/// A temp tree with a config folder, a repository and a managed folder.
struct Tree {
    root: tempfile::TempDir,
}

impl Tree {
    fn new() -> Self {
        let tree = Self {
            root: tempfile::tempdir().unwrap(),
        };
        std::fs::create_dir_all(tree.path("repo/sub/deep")).unwrap();
        tree.write("repo/.git/HEAD", "ref: refs/heads/main\n");
        tree
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.path().canonicalize().unwrap().join(relative)
    }

    fn write(&self, relative: &str, text: &str) {
        let path = self.path(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn places(&self) -> RulePlaces {
        RulePlaces {
            config_dir: Some(self.path("config")),
            start: vec![self.path("repo/sub")],
            cwd: Some(self.path("repo/sub/deep")),
            home: Some(self.path("home")),
            managed_dir: self.path("managed"),
            profiles: vec![self.path("profiles/p.plist")],
        }
    }

    fn verdict(&self) -> Verdict {
        self.places().read().verdict("git log")
    }
}

const DENY: &str = r#"{"permissions":{"deny":["Bash(git log *)"]}}"#;

#[test]
fn every_documented_place_is_read() {
    assert_eq!(Tree::new().verdict(), Verdict::Clear, "no file");
    for file in [
        "config/settings.json",
        "repo/sub/.claude/settings.json",
        "repo/.claude/settings.local.json",
        "managed/managed-settings.json",
        "managed/managed-settings.d/10-team.json",
    ] {
        let tree = Tree::new();
        tree.write(file, DENY);
        assert_eq!(tree.verdict(), Verdict::Deny, "{file}");
    }
}

/// A deny rule in such a file asks, so the host decides.
#[test]
fn a_file_that_claude_code_possibly_reads_asks() {
    for file in [
        "repo/sub/.claude/settings.local.json",
        "repo/sub/deep/.claude/settings.json",
        "repo/sub/deep/.claude/settings.local.json",
    ] {
        let tree = Tree::new();
        tree.write(file, DENY);
        assert_eq!(tree.verdict(), Verdict::Ask, "{file}");
    }
}

#[test]
fn the_local_file_of_the_start_folder_is_read_outside_a_repository() {
    let tree = Tree::new();
    std::fs::remove_dir_all(tree.path("repo/.git")).unwrap();
    tree.write("repo/sub/.claude/settings.local.json", DENY);
    assert_eq!(tree.verdict(), Verdict::Deny);
}

#[test]
fn a_file_that_claude_code_does_not_read_has_no_effect() {
    for file in [
        ".claude/settings.local.json",
        "home/.claude/settings.local.json",
        "repo/.claude/settings.json",
        "managed/managed-settings.d/notes.txt",
        "managed/other.json",
    ] {
        let tree = Tree::new();
        tree.write(file, DENY);
        assert_eq!(tree.verdict(), Verdict::Clear, "{file}");
    }
}

#[test]
fn the_local_file_of_the_main_checkout_is_read_from_a_worktree() {
    let tree = Tree::new();
    std::fs::remove_dir_all(tree.path("repo/.git")).unwrap();
    tree.write("main/.git/HEAD", "ref: refs/heads/main\n");
    tree.write("main/.git/worktrees/repo/HEAD", "ref: refs/heads/x\n");
    tree.write("main/.git/worktrees/repo/commondir", "../..\n");
    let pointer = tree.path("main/.git/worktrees/repo");
    tree.write("repo/.git", &format!("gitdir: {}\n", pointer.display()));
    assert_eq!(tree.verdict(), Verdict::Clear);
    tree.write("main/.claude/settings.local.json", DENY);
    assert_eq!(tree.verdict(), Verdict::Deny);
}

#[test]
fn a_place_that_cannot_be_read_asks() {
    type Prepare = fn(&Tree, &mut RulePlaces);
    let cases: &[(&str, Prepare)] = &[
        ("config folder", |_, places| places.config_dir = None),
        ("command folder", |_, places| places.cwd = None),
        ("profile", |tree, _| tree.write("profiles/p.plist", "x")),
        ("drop-in is a file", |tree, _| {
            tree.write("managed/managed-settings.d", "x");
        }),
        ("too many drop-in files", |tree, _| {
            for n in 0..=MAX_MANAGED_FILES {
                tree.write(&format!("managed/managed-settings.d/{n}.json"), "{}");
            }
        }),
        ("broken drop-in file", |tree, _| {
            tree.write("managed/managed-settings.d/a.json", "{");
        }),
    ];
    for (name, prepare) in cases {
        let tree = Tree::new();
        let mut places = tree.places();
        prepare(&tree, &mut places);
        assert_eq!(places.read().verdict("git log"), Verdict::Ask, "{name}");
    }
}
