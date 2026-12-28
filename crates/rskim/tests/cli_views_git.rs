//! A short view of a git command or of `tree` never hides the cause.
//!
//! Each git test makes a scratch repo with invented data and fixed dates, so two
//! repos of one fixture give the same commit ids.

mod common;

use std::path::{Path, PathBuf};
use std::process::Output;

const GIT_ENV: &[(&str, &str)] = &[
    ("GIT_CONFIG_GLOBAL", "/dev/null"),
    ("GIT_CONFIG_NOSYSTEM", "1"),
    ("GIT_AUTHOR_NAME", "Ann"),
    ("GIT_AUTHOR_EMAIL", "ann@example.com"),
    ("GIT_AUTHOR_DATE", "2020-01-02T03:04:05+00:00"),
    ("GIT_COMMITTER_NAME", "Ann"),
    ("GIT_COMMITTER_EMAIL", "ann@example.com"),
    ("GIT_COMMITTER_DATE", "2020-01-02T03:04:05+00:00"),
    ("LC_ALL", "C"),
];

/// A scratch folder that holds one work repo and the repos next to it.
struct Repo {
    root: tempfile::TempDir,
    dir: PathBuf,
}

impl Repo {
    fn new() -> Self {
        let root = tempfile::tempdir().expect("tempdir");
        let dir = root.path().join("work");
        std::fs::create_dir(&dir).expect("create work dir");
        let repo = Self { root, dir };
        repo.git(&["init", "-q", "-b", "main"]);
        repo
    }

    fn run(&self, dir: &Path, args: &[&str]) -> Output {
        std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .envs(GIT_ENV.iter().copied())
            .output()
            .expect("git")
    }

    /// A setup step, which must pass.
    fn git_at(&self, dir: &Path, args: &[&str]) {
        let out = self.run(dir, args);
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn git(&self, args: &[&str]) {
        self.git_at(&self.dir, args);
    }

    /// The command that the user typed.
    fn raw(&self, args: &[&str]) -> Output {
        self.run(&self.dir, args)
    }

    fn skim(&self, args: &[&str]) -> Output {
        let mut command = common::skim();
        command.arg("git").args(args).current_dir(&self.dir);
        for (key, value) in GIT_ENV {
            command.env(key, value);
        }
        command
            .env_remove("SKIM_PASSTHROUGH")
            .env_remove("SKIM_DEBUG");
        command.output().expect("skim")
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.dir.join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("create parent");
        std::fs::write(path, text).expect("write");
    }

    fn commit_all(&self, message: &str) {
        self.git(&["add", "-A"]);
        self.git(&["commit", "-q", "-m", message]);
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// skim gave the same bytes and the same exit code as the typed command.
fn assert_raw(skim: &Output, raw: &Output) {
    assert_eq!(text(&skim.stdout), text(&raw.stdout), "stdout");
    assert_eq!(text(&skim.stderr), text(&raw.stderr), "stderr");
    assert_eq!(skim.status.code(), raw.status.code(), "exit code");
}

fn assert_has(haystack: &str, needle: &str) {
    assert!(
        haystack.contains(needle),
        "missing {needle:?} in:\n{haystack}"
    );
}

/// The typed command and skim read the same repo.
fn assert_serves_raw(repo: &Repo, args: &[&str], cause: &str) {
    let raw = repo.raw(args);
    assert_has(&(text(&raw.stdout) + &text(&raw.stderr)), cause);
    assert_raw(&repo.skim(args), &raw);
}

// ============================================================================
// git status
// ============================================================================

#[test]
fn status_in_a_rebase_with_a_conflict_is_gits_own_text() {
    let repo = Repo::new();
    repo.write("f.txt", "base\n");
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "-b", "topic"]);
    repo.write("f.txt", "topic\n");
    repo.commit_all("topic");
    repo.git(&["checkout", "-q", "main"]);
    repo.git(&["rm", "-q", "f.txt"]);
    repo.git(&["commit", "-q", "-m", "remove"]);
    repo.git(&["checkout", "-q", "topic"]);
    assert!(!repo.raw(&["rebase", "main"]).status.success());

    assert_serves_raw(&repo, &["status"], "deleted by us");
    assert_serves_raw(&repo, &["status"], "rebase");
}

#[test]
fn status_of_a_merge_with_each_conflict_fixed_is_gits_own_text() {
    let repo = Repo::new();
    repo.write("f.txt", "base\n");
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "-b", "side"]);
    repo.write("f.txt", "side\n");
    repo.commit_all("side");
    repo.git(&["checkout", "-q", "main"]);
    repo.write("f.txt", "main\n");
    repo.commit_all("main");
    assert!(!repo.raw(&["merge", "side"]).status.success());
    repo.write("f.txt", "both\n");
    repo.git(&["add", "f.txt"]);

    assert_serves_raw(&repo, &["status"], "you are still merging");
}

#[test]
fn status_of_a_detached_head_names_the_commit() {
    let repo = Repo::new();
    repo.write("f.txt", "base\n");
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "--detach"]);
    repo.write("f.txt", "changed\n");

    assert_serves_raw(&repo, &["status"], "HEAD detached at");
}

#[test]
fn status_keeps_the_stash_line_in_its_short_view() {
    let repo = Repo::new();
    for name in ["a.txt", "b.txt", "c.txt"] {
        repo.write(name, "base\n");
    }
    repo.commit_all("base");
    repo.write("a.txt", "stashed\n");
    repo.git(&["stash", "push", "-q"]);
    repo.git(&["config", "status.showStash", "true"]);
    for name in ["a.txt", "b.txt", "c.txt"] {
        repo.write(name, "changed\n");
    }

    let out = text(&repo.skim(&["status"]).stdout);
    assert_has(&out, "3 modified");
    assert_has(&out, "Your stash currently has 1 entry");
}

#[test]
fn status_of_a_sparse_checkout_keeps_its_state() {
    let repo = Repo::new();
    for name in ["in/a.txt", "in/b.txt", "out/c.txt"] {
        repo.write(name, "base\n");
    }
    repo.commit_all("base");
    repo.git(&["sparse-checkout", "set", "in"]);
    repo.write("in/a.txt", "changed\n");

    let out = text(&repo.skim(&["status"]).stdout);
    assert_has(&out, "in/a.txt");
    assert_has(&out, "You are in a sparse checkout");
}

#[test]
fn status_with_a_changed_submodule_keeps_its_state() {
    let repo = Repo::new();
    let source = repo.root.path().join("lib-source");
    std::fs::create_dir(&source).expect("create source");
    repo.git_at(&source, &["init", "-q", "-b", "main"]);
    std::fs::write(source.join("l.txt"), "lib\n").expect("write");
    repo.git_at(&source, &["add", "-A"]);
    repo.git_at(&source, &["commit", "-q", "-m", "lib"]);
    repo.git(&[
        "-c",
        "protocol.file.allow=always",
        "submodule",
        "add",
        "-q",
        "../lib-source",
        "lib",
    ]);
    repo.git(&["commit", "-q", "-m", "add lib"]);
    repo.write("lib/l.txt", "changed\n");

    assert_serves_raw(&repo, &["status"], "(modified content)");
}

#[test]
fn a_normal_status_stays_short() {
    let repo = Repo::new();
    repo.write("a.txt", "one\n");
    repo.write("b.txt", "one\n");
    repo.commit_all("base");
    repo.write("a.txt", "two\n");
    repo.git(&["mv", "b.txt", "c.txt"]);
    repo.write("c.txt", "one\ntwo\n");
    repo.write("new.txt", "new\n");

    let raw = repo.raw(&["status"]);
    let skim = repo.skim(&["status"]);
    let out = text(&skim.stdout);
    assert!(skim.stdout.len() < raw.stdout.len(), "{out}");
    assert_has(&out, "branch: main");
    assert_has(&out, "modified: M a.txt");
    assert_has(&out, "untracked: new.txt");
    // The rename and the change after it are two facts.
    assert_has(&out, "renamed: b.txt -> c.txt");
    assert_has(&out, "modified: M c.txt");
}

#[cfg(unix)]
#[test]
fn status_shows_the_warning_of_git_next_to_its_view() {
    use std::os::unix::fs::PermissionsExt as _;

    let repo = Repo::new();
    repo.write("a.txt", "one\n");
    repo.commit_all("base");
    repo.write("a.txt", "two\n");
    let locked = repo.dir.join("locked");
    std::fs::create_dir(&locked).expect("create");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).expect("lock");

    let raw = repo.raw(&["status"]);
    let skim = repo.skim(&["status"]);
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).expect("unlock");

    assert_has(&text(&raw.stderr), "warning: could not open directory");
    assert_has(&text(&skim.stdout), "modified: M a.txt");
    assert_eq!(text(&skim.stderr), text(&raw.stderr));
}
