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

// ============================================================================
// git commit, fetch and push
// ============================================================================

/// A work repo with a staged file and a hook that speaks.
#[cfg(unix)]
fn commit_fixture() -> Repo {
    let repo = Repo::new();
    repo.write("a.txt", "one\n");
    repo.commit_all("base");
    common::write_executable(
        &repo.dir.join(".git/hooks/pre-commit"),
        b"#!/bin/sh\necho 'HOOK: lint was skipped, tool not found'\n",
    );
    repo.write("new.txt", "new\n");
    repo.git(&["add", "new.txt"]);
    repo
}

#[cfg(unix)]
#[test]
fn commit_keeps_the_commit_id_and_the_hook_text() {
    let raw = commit_fixture().raw(&["commit", "-m", "add new"]);
    let skim = commit_fixture().skim(&["commit", "-m", "add new"]);

    assert_has(&text(&raw.stderr), "HOOK: lint was skipped");
    assert_has(&text(&raw.stdout), "[main ");
    assert_raw(&skim, &raw);
}

#[cfg(unix)]
#[test]
fn commit_json_holds_each_line() {
    let skim = commit_fixture().skim(&["commit", "-m", "add new", "--json"]);

    let value: serde_json::Value = serde_json::from_slice(&skim.stdout).expect("json");
    let all = value.to_string();
    for needle in [
        "HOOK: lint was skipped",
        "[main ",
        "create mode 100644 new.txt",
    ] {
        assert_has(&all, needle);
    }
}

/// `origin.git` next to the work repo, with one commit on `main`.
fn with_origin(repo: &Repo) {
    repo.git_at(
        repo.root.path(),
        &["init", "-q", "--bare", "-b", "main", "origin.git"],
    );
    repo.write("a.txt", "one\n");
    repo.commit_all("base");
    repo.git(&["remote", "add", "origin", "../origin.git"]);
    repo.git(&["push", "-q", "-u", "origin", "main"]);
}

/// The remote got a rewritten branch and a new tag after the last fetch.
fn fetch_fixture() -> Repo {
    let repo = Repo::new();
    with_origin(&repo);
    repo.git(&["checkout", "-q", "-b", "topic"]);
    repo.write("t.txt", "one\n");
    repo.commit_all("topic one");
    repo.git(&["push", "-q", "origin", "topic"]);
    repo.git_at(repo.root.path(), &["clone", "-q", "origin.git", "other"]);
    let other = repo.root.path().join("other");
    repo.git_at(&other, &["checkout", "-q", "topic"]);
    repo.git_at(&other, &["commit", "-q", "--amend", "-m", "topic two"]);
    repo.git_at(&other, &["push", "-q", "--force", "origin", "topic"]);
    repo.git_at(&other, &["tag", "v9.9.9"]);
    repo.git_at(&other, &["push", "-q", "origin", "v9.9.9"]);
    repo
}

#[test]
fn fetch_keeps_the_ranges_the_forced_update_and_the_new_tag() {
    let raw = fetch_fixture().raw(&["fetch"]);
    let skim = fetch_fixture().skim(&["fetch"]);

    for needle in ["(forced update)", "...", "[new tag]"] {
        assert_has(&text(&raw.stderr), needle);
    }
    assert_raw(&skim, &raw);
}

/// A new branch to push, and a server that speaks.
#[cfg(unix)]
fn push_fixture() -> Repo {
    let repo = Repo::new();
    with_origin(&repo);
    common::write_executable(
        &repo.root.path().join("origin.git/hooks/post-receive"),
        b"#!/bin/sh\necho 'WARNING: this repository moves next week' >&2\n",
    );
    repo.git(&["checkout", "-q", "-b", "feat"]);
    repo.write("f.txt", "one\n");
    repo.commit_all("feat");
    repo
}

#[cfg(unix)]
#[test]
fn push_keeps_the_upstream_line_and_the_text_of_the_server() {
    let args = ["push", "-u", "origin", "feat"];
    let raw = push_fixture().raw(&args);
    let skim = push_fixture().skim(&args);

    assert_has(&text(&raw.stdout), "set up to track");
    assert_has(&text(&raw.stderr), "this repository moves next week");
    assert_raw(&skim, &raw);
}

#[cfg(unix)]
#[test]
fn push_json_holds_each_line() {
    let skim = push_fixture().skim(&["push", "-u", "origin", "feat", "--json"]);

    let value: serde_json::Value = serde_json::from_slice(&skim.stdout).expect("json");
    let all = value.to_string();
    for needle in [
        "set up to track",
        "this repository moves next week",
        "feat -> feat",
    ] {
        assert_has(&all, needle);
    }
}

#[cfg(unix)]
#[test]
fn push_removes_url_user_info_from_the_text_of_a_server_on_a_good_run() {
    let repo = push_fixture();
    common::write_executable(
        &repo.root.path().join("origin.git/hooks/post-receive"),
        b"#!/bin/sh\necho 'mirror: https://user:FAKEPASS@example.com/x.git' >&2\n",
    );

    let skim = repo.skim(&["push", "origin", "feat"]);
    let err = text(&skim.stderr);
    assert!(skim.status.success(), "{err}");
    assert_has(&err, "mirror: https://example.com/x.git");
    assert!(!err.contains("FAKEPASS"), "{err}");
}

// ============================================================================
// git log
// ============================================================================

/// A history with a merge commit and a note.
fn merge_fixture() -> Repo {
    let repo = Repo::new();
    repo.write("a.txt", "one\n");
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "-b", "side"]);
    repo.write("s.txt", "side\n");
    repo.commit_all("side");
    repo.git(&["checkout", "-q", "main"]);
    repo.write("m.txt", "main\n");
    repo.commit_all("on main");
    repo.git(&["merge", "-q", "--no-ff", "side", "-m", "merge side"]);
    repo.git(&["notes", "add", "-m", "do not release this one", "HEAD~1"]);
    repo
}

#[test]
fn log_counts_the_notes_and_the_merge_parents_that_it_hides() {
    let repo = merge_fixture();
    let skim = repo.skim(&["log"]);
    let err = text(&skim.stderr);

    assert_has(&text(&skim.stdout), "merge side");
    assert_has(&err, "notes are hidden (1 of 4 commits have one)");
    assert_has(&err, "merge parents are hidden (1 of 4 commits are merges)");
    assert_has(&err, "SKIM_PASSTHROUGH=1");
    assert!(!err.contains("commit bodies"), "{err}");
}

#[test]
fn log_keeps_the_decorations_that_the_config_asks_for() {
    let repo = merge_fixture();
    repo.git(&["tag", "v1.0.0"]);
    repo.git(&["config", "log.decorate", "short"]);

    let out = text(&repo.skim(&["log", "-n", "3"]).stdout);
    assert_has(&out, "tag: v1.0.0");
    assert_has(&out, "HEAD -> main");
}

#[test]
fn log_keeps_the_warning_of_git() {
    let repo = merge_fixture();
    repo.git(&["branch", "dup"]);
    repo.git(&["tag", "dup"]);

    let raw = repo.raw(&["log", "dup"]);
    let skim = repo.skim(&["log", "dup"]);
    assert_has(&text(&raw.stderr), "ambiguous");
    assert_has(&text(&skim.stderr), &text(&raw.stderr));
    assert_has(&text(&skim.stdout), "merge side");
}

// ============================================================================
// git diff
// ============================================================================

const SOURCE: &str = "fn alpha() {\n    let x = 1;\n}\n\nfn beta() {\n    let y = 2;\n}\n";

fn source_fixture() -> Repo {
    let repo = Repo::new();
    repo.write("a.rs", SOURCE);
    repo.write("run.sh", "#!/bin/sh\n");
    repo.commit_all("base");
    repo.write("a.rs", &SOURCE.replace("x = 1", "x = 100"));
    repo
}

#[test]
fn a_normal_diff_stays_short() {
    let repo = source_fixture();
    let args = ["diff", "--full-index"];
    let skim = repo.skim(&args);
    let out = text(&skim.stdout);
    assert!(skim.stdout.len() + skim.stderr.len() < repo.raw(&args).stdout.len());
    assert_has(&out, "a.rs (modified)");
    assert_has(&out, "let x = 100;");
}

#[test]
fn plain_diff_serves_raw_when_only_the_notice_exceeds_the_budget() {
    let repo = source_fixture();
    assert_notice_cost_selects_raw(&repo, "diff");
}

#[test]
fn plain_show_serves_raw_when_only_the_notice_exceeds_the_budget() {
    let repo = source_fixture();
    repo.commit_all("change x");
    assert_notice_cost_selects_raw(&repo, "show");
}

fn assert_notice_cost_selects_raw(repo: &Repo, tool: &str) {
    let raw = repo.raw(&[tool]);
    // A full index changes the raw patch, not the short view.
    let wide = repo.skim(&[tool, "--full-index"]);
    assert!(raw.status.success() && wide.status.success());
    let raw_text = text(&raw.stdout);
    let view = text(&wide.stdout);
    let notice = text(&wide.stderr);
    assert_has(&view, "a.rs (modified)");
    assert_has(&notice, "index lines");
    let raw_text = raw_text.trim();
    let view = view.trim();
    let counter = rskim_tokens::counter_for_model("gpt-4").unwrap();
    assert!(view.len() < raw_text.len() && counter.count(view) < counter.count(raw_text));
    assert!(view.len() + notice.trim_end().len() >= raw_text.len());
    let skim = repo.skim(&[tool]);
    assert_eq!(skim.stdout, raw.stdout, "{tool} stdout");
    assert_eq!(skim.stderr, raw.stderr, "{tool} stderr");
    assert_eq!(skim.status, raw.status, "{tool} status");
}

#[test]
fn diff_notice_does_not_claim_kept_text_hunk_headers() {
    let repo = Repo::new();
    let path = format!("{}.txt", "long-file-name-".repeat(8));
    let old: String = (1..=25).map(|n| format!("line {n}\n")).collect();
    repo.write(&path, &old);
    repo.commit_all("base");
    repo.write(
        &path,
        &old.replace("line 3\n", "@@ content\n")
            .replace("line 23\n", "index content\n"),
    );

    let raw = repo.raw(&["diff"]);
    let skim = repo.skim(&["diff"]);
    assert!(raw.status.success() && skim.status.success());
    let raw_text = text(&raw.stdout);
    let hunks: Vec<_> = raw_text
        .lines()
        .filter(|line| line.starts_with("@@ "))
        .collect();
    assert_eq!(hunks.len(), 2);
    let view = text(&skim.stdout);
    for hunk in hunks {
        assert!(view.lines().any(|line| line == hunk), "missing {hunk:?}");
    }
    let notice = text(&skim.stderr);
    assert_has(&notice, "index lines");
    assert!(!notice.contains("original hunk headers"), "{notice}");
}

#[test]
fn diff_pure_rename_discloses_similarity_or_serves_raw() {
    let repo = Repo::new();
    repo.write("old.txt", "same content\n");
    repo.commit_all("base");
    repo.git(&["mv", "old.txt", "new.txt"]);

    let args = ["diff", "--cached", "-M"];
    let raw = repo.raw(&args);
    let skim = repo.skim(&args);
    assert!(raw.status.success() && skim.status.success());
    assert_has(&text(&raw.stdout), "similarity index 100%");
    if skim.stdout == raw.stdout {
        assert_raw(&skim, &raw);
    } else {
        assert_has(&text(&skim.stderr), "similarity lines");
        assert!(skim.stdout.len() + skim.stderr.len() <= raw.stdout.len());
    }
}

#[cfg(unix)]
#[test]
fn diff_keeps_a_mode_change() {
    let repo = source_fixture();
    repo.git(&["config", "core.filemode", "true"]);
    common::write_executable(&repo.dir.join("run.sh"), b"#!/bin/sh\n");

    assert_serves_raw(&repo, &["diff"], "new mode 100755");
}

#[test]
fn diff_keeps_a_summary_before_the_patch() {
    let repo = source_fixture();
    repo.write("extra.rs", "fn extra() {}\n");
    repo.git(&["add", "-A"]);

    let args = ["diff", "--cached", "-p", "--summary"];
    assert_serves_raw(&repo, &args, "create mode 100644 extra.rs");
}

#[test]
fn diff_keeps_a_conflict_next_to_a_normal_file() {
    let repo = Repo::new();
    repo.write("a.rs", SOURCE);
    repo.write("z.txt", "base\n");
    repo.commit_all("base");
    repo.git(&["checkout", "-q", "-b", "side"]);
    repo.write("z.txt", "side\n");
    repo.commit_all("side");
    repo.git(&["checkout", "-q", "main"]);
    repo.write("z.txt", "main\n");
    repo.commit_all("main");
    assert!(!repo.raw(&["merge", "side"]).status.success());
    repo.write("a.rs", &SOURCE.replace("x = 1", "x = 100"));

    assert_serves_raw(&repo, &["diff"], "diff --cc z.txt");
}

#[test]
fn diff_shows_the_warning_of_git_byte_for_byte() {
    let repo = source_fixture();
    repo.git(&["config", "core.autocrlf", "true"]);

    let args = ["diff", "--full-index"];
    let raw = repo.raw(&args);
    let skim = repo.skim(&args);
    assert_has(&text(&raw.stderr), "warning:");
    let notice = skim.stderr.strip_prefix(raw.stderr.as_slice()).unwrap();
    assert_has(&text(notice), "[skim] git diff:");
    assert_has(&text(&skim.stdout), "a.rs (modified)");
}

// ============================================================================
// git show
// ============================================================================

#[test]
fn a_normal_show_stays_short_and_keeps_the_date() {
    let repo = source_fixture();
    repo.commit_all("change x");

    let args = ["show", "--full-index"];
    let raw = repo.raw(&args);
    let skim = repo.skim(&args);
    let out = text(&skim.stdout);
    assert!(
        skim.stdout.len() + skim.stderr.len() < raw.stdout.len(),
        "{out}"
    );
    assert_has(&out, "a.rs (modified)");
    assert_has(&out, "Thu Jan 2 03:04:05 2020");
}

#[test]
fn show_of_a_merge_with_a_fixed_conflict_is_gits_own_text() {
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
    repo.commit_all("merge side");

    assert_serves_raw(&repo, &["show"], "diff --cc f.txt");
}

#[test]
fn show_of_two_commits_keeps_both_headers() {
    let repo = source_fixture();
    repo.commit_all("change x");

    assert_serves_raw(&repo, &["show", "HEAD", "HEAD~1"], "    base");
}

#[test]
fn show_keeps_the_names_that_point_at_the_commit() {
    let repo = source_fixture();
    repo.commit_all("change x");
    repo.git(&["tag", "v1.0.0"]);
    repo.git(&["config", "log.decorate", "short"]);

    assert_serves_raw(&repo, &["show"], "tag: v1.0.0");
}

#[cfg(unix)]
#[test]
fn show_keeps_a_mode_change() {
    let repo = source_fixture();
    repo.git(&["config", "core.filemode", "true"]);
    common::write_executable(&repo.dir.join("run.sh"), b"#!/bin/sh\n");
    repo.commit_all("make it run");

    assert_serves_raw(&repo, &["show"], "new mode 100755");
}

// ============================================================================
// tree
// ============================================================================

/// `skim tree` with a stand-in `tree` that prints `listing`.
#[cfg(unix)]
fn skim_tree(listing: &str, args: &[&str]) -> Output {
    let dir = tempfile::tempdir().expect("tempdir");
    common::make_stub(dir.path(), "tree", listing, "", 0);
    let mut command = common::skim();
    command
        .arg("tree")
        .args(args)
        .current_dir(dir.path())
        .env("PATH", common::stub_path(dir.path()))
        .env_remove("SKIM_PASSTHROUGH")
        .env_remove("SKIM_DEBUG");
    command.output().expect("skim")
}

/// Folders four levels deep, with `files` files at the fifth level.
#[cfg(unix)]
fn deep_listing(files: usize, last: &str) -> String {
    let mut listing = String::from(
        ".\n\u{2514}\u{2500}\u{2500} a\n    \u{2514}\u{2500}\u{2500} b\n        \u{2514}\u{2500}\u{2500} c\n            \u{2514}\u{2500}\u{2500} d\n",
    );
    for i in 0..files {
        listing.push_str(&format!(
            "                \u{251c}\u{2500}\u{2500} deep-file-{i:03}.txt\n"
        ));
    }
    listing.push_str(last);
    listing.push_str("\n5 directories, 41 files\n");
    listing
}

#[cfg(unix)]
#[test]
fn tree_counts_the_names_that_it_hides_and_names_the_way_to_them() {
    let listing = deep_listing(
        40,
        "                \u{2514}\u{2500}\u{2500} e [error opening dir]\n",
    );
    let out = text(&skim_tree(&listing, &[]).stdout);

    assert_has(&out, "40 entries omitted (5 of 45 shown)");
    assert_has(&out, "SKIM_PASSTHROUGH=1");
    assert_has(&out, "[error opening dir]");
    assert_has(&out, "5 directories, 41 files");
    assert!(!out.contains("deep-file-000"), "{out}");
}

#[cfg(unix)]
#[test]
fn tree_with_no_hidden_name_is_the_text_of_tree() {
    let listing = deep_listing(0, "");
    assert_eq!(text(&skim_tree(&listing, &[]).stdout), listing);
}

#[cfg(unix)]
#[test]
fn tree_json_of_tree_keeps_each_name() {
    let listing = "[\n  {\"type\":\"directory\",\"name\":\".\",\"contents\":[\n    {\"type\":\"file\",\"name\":\"only.txt\"}\n  ]}\n,\n  {\"type\":\"report\",\"directories\":0,\"files\":1}\n]\n";
    assert_eq!(text(&skim_tree(listing, &["-J"]).stdout), listing);
}
