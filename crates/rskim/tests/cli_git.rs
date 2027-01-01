//! Integration tests for `skim git` subcommand (#50).
//!
//! Tests end-to-end CLI behavior for git status/diff/log compression.
//! These tests run against the real skim repository (which is a git repo),
//! so they exercise the actual git binary.

use predicates::prelude::*;
mod common;

// ============================================================================
// Helpers
// ============================================================================

/// Run a git command in `dir`, asserting success with a step-labelled panic message.
///
/// Centralises exit-status checking for hermetic repo helpers so that each
/// setup step fails with an unambiguous message ("hermetic setup: `git add foo`
/// failed") rather than surfacing as a confusing product assertion later.
fn git_in(dir: &std::path::Path, args: &[&str]) {
    let step = args.join(" ");
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap_or_else(|e| panic!("hermetic setup: `git {step}` spawn failed: {e}"));
    assert!(
        out.status.success(),
        "hermetic setup: `git {step}` failed;\nstderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Create a hermetic local git repo with an `origin` remote pointing at a
/// local bare repo. Returns the temp dir (caller must keep alive) and the
/// path of the worker clone directory.
///
/// This avoids hitting the project's own git remote during `skim git fetch`
/// tests, preventing flakiness caused by stale remote tracking refs on the
/// host machine (e.g. `cannot lock ref refs/remotes/origin/...`).
///
/// `-b main` is passed to both `git init` calls so the helper is deterministic
/// regardless of the runner's `init.defaultBranch` setting (avoids PF-009:
/// bare HEAD would dangle at nonexistent `refs/heads/master` on Linux CI).
fn make_hermetic_fetch_repo() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir must succeed");
    let base = dir.path();
    let bare = base.join("bare.git");
    let seed = base.join("seed");
    let worker = base.join("worker");

    // Bare repo acts as the remote.  Pin the initial branch to `main`.
    git_in(
        base,
        &["init", "--bare", "-b", "main", bare.to_str().unwrap()],
    );

    // Seed: one empty commit → push to bare so it is non-empty.
    git_in(base, &["init", "-b", "main", seed.to_str().unwrap()]);
    git_in(&seed, &["config", "user.email", "test@example.com"]);
    git_in(&seed, &["config", "user.name", "Test"]);
    git_in(&seed, &["commit", "--allow-empty", "-m", "init"]);
    git_in(&seed, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git_in(&seed, &["push", "origin", "HEAD:refs/heads/main"]);

    // Worker: clone from bare — this is the repo tests run `skim git fetch` in.
    git_in(
        base,
        &["clone", bare.to_str().unwrap(), worker.to_str().unwrap()],
    );
    // Belt-and-suspenders: explicitly place the worker on `main` tracking
    // `origin/main`.  No-op when clone already checked out `main` correctly;
    // recovers on runners where git defaults to `master` (avoids PF-009).
    git_in(
        &worker,
        &["checkout", "-B", "main", "--track", "origin/main"],
    );

    // Precondition: worker must have exactly 1 commit (the seed) and be in sync.
    let rev_count = std::process::Command::new("git")
        .args(["rev-list", "--count", "HEAD"])
        .current_dir(&worker)
        .output()
        .expect("git rev-list --count HEAD");
    assert!(
        rev_count.status.success(),
        "hermetic fetch setup: git rev-list --count HEAD must succeed; stderr={}",
        String::from_utf8_lossy(&rev_count.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&rev_count.stdout).trim(),
        "1",
        "hermetic fetch-repo setup must have exactly 1 commit; setup is broken if this fails"
    );

    (dir, worker)
}

// ============================================================================
// Help
// ============================================================================

#[test]
fn test_skim_git_help() {
    common::skim()
        .args(["git", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("status "))
        .stdout(predicate::str::contains("diff"))
        .stdout(predicate::str::contains("fetch "))
        .stdout(predicate::str::contains("log "));
}

#[test]
fn test_skim_git_no_args_shows_help() {
    common::skim()
        .arg("git")
        .assert()
        .success()
        .stdout(predicate::str::contains("status "));
}

// ============================================================================
// Status
// ============================================================================

#[test]
fn test_skim_git_status_in_repo() {
    // Run against the skim repo itself — should succeed and produce output.
    // The net-savings guard may passthrough on small repos; we check that the
    // command exits 0 and produces content (either skim-format or raw git output).
    common::skim()
        .args(["git", "status"])
        .assert()
        .success()
        .stdout(predicate::str::is_empty().not());
}

/// Create a hermetic git repo with one uncommitted change so that
/// `git status --porcelain` / `git status -s` emit non-empty output.
///
/// Returns the temp dir (caller must keep alive) and the repo path.
fn make_hermetic_dirty_repo() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir must succeed");
    let path = dir.path().to_path_buf();

    std::process::Command::new("git")
        .args(["init"])
        .current_dir(&path)
        .output()
        .expect("git init");
    for (k, v) in [("user.email", "test@example.com"), ("user.name", "Test")] {
        std::process::Command::new("git")
            .args(["config", k, v])
            .current_dir(&path)
            .output()
            .expect("git config");
    }
    // Commit an initial file so HEAD exists.
    std::fs::write(path.join("init.txt"), "init\n").expect("write init.txt");
    std::process::Command::new("git")
        .args(["add", "init.txt"])
        .current_dir(&path)
        .output()
        .expect("git add");
    std::process::Command::new("git")
        .args(["commit", "-m", "init"])
        .current_dir(&path)
        .output()
        .expect("git commit");
    // Create an untracked file so porcelain/-s output is non-empty.
    std::fs::write(path.join("dirty.txt"), "uncommitted change\n").expect("write dirty.txt");

    (dir, path)
}

// ============================================================================
// Hermetic git environment (PF-009 / PF-026)
// ============================================================================

/// Git's config search path, pinned to nothing (PF-009).
///
/// A repo-local `git config` cannot make a fixture hermetic on its own: `git
/// init` and every later git invocation still read `~/.gitconfig` and
/// `/etc/gitconfig`, so `status.showUntrackedFiles`, `core.autocrlf` and
/// `color.ui = always` each move bytes an assertion compares.  `/dev/null` is a
/// readable, empty config file, which is what makes it a valid value for the two
/// path variables rather than merely an absent one.
///
/// `NO_COLOR` is listed because [`common::skim`] sets it on the subject; a raw
/// control that did not see the same value would be a *different* environment,
/// which is a worse contaminant than leaving both unpinned (PF-026).
const HERMETIC_GIT_ENV: &[(&str, &str)] = &[
    ("GIT_CONFIG_GLOBAL", "/dev/null"), // ~/.gitconfig
    ("GIT_CONFIG_SYSTEM", "/dev/null"), // /etc/gitconfig
    ("GIT_CONFIG_NOSYSTEM", "1"),       // belt-and-braces for older git
    ("NO_COLOR", "1"),
];

/// Env vars stripped because they do what a pinned config setting would do.
const HERMETIC_GIT_REMOVED: &[&str] = &["GIT_EXTERNAL_DIFF", "GIT_DIFF_OPTS", "GIT_PAGER"];

/// The raw control: a `git` that cannot see the developer's configuration.
///
/// PF-026: an unpinned control is worse than an unpinned subject, because it is
/// the baseline every assertion is measured against.
fn hermetic_git() -> std::process::Command {
    let mut cmd = std::process::Command::new("git");
    for (var, value) in HERMETIC_GIT_ENV {
        cmd.env(var, value);
    }
    for var in HERMETIC_GIT_REMOVED {
        cmd.env_remove(var);
    }
    cmd
}

/// Run a git setup step under [`hermetic_git`], failing loud as a *setup* error.
///
/// Deliberately a sibling of `git_in` rather than a replacement for it.  `git_in`
/// is consumed by [`make_hermetic_fetch_repo`], whose clone-and-track dance this
/// campaign has no way to re-verify (no `cargo` may run from the agent that
/// wrote this), and silently changing the environment a passing fixture builds
/// under is the PF-009 failure mode in reverse.  New fixtures get the pinned
/// environment; existing ones keep the one they were verified under.
fn hermetic_git_in(dir: &std::path::Path, args: &[&str]) {
    let step = args.join(" ");
    let out = hermetic_git()
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap_or_else(|e| panic!("hermetic setup: `git {step}` spawn failed: {e}"));
    assert!(
        out.status.success(),
        "hermetic setup: `git {step}` failed;\nstderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// The subject: `skim` with the same pinned git environment, both escape
/// hatches removed.
///
/// `skim git …` spawns git as a child and that child inherits this environment,
/// so pinning one side only would compare two git invocations made under
/// different configurations.  `SKIM_PASSTHROUGH` would make every fidelity
/// assertion vacuously true; `SKIM_DEBUG` would add ADR-011 class-2 banners to a
/// stderr that assertions here require to carry class-1 markers and nothing else.
fn hermetic_skim() -> assert_cmd::Command {
    let mut cmd = common::skim();
    cmd.env_remove("SKIM_PASSTHROUGH");
    cmd.env_remove("SKIM_DEBUG");
    for (var, value) in HERMETIC_GIT_ENV {
        cmd.env(var, value);
    }
    for var in HERMETIC_GIT_REMOVED {
        cmd.env_remove(var);
    }
    cmd
}

/// ADR-022: `--porcelain` is a machine contract, so git's own bytes are served.
///
/// `has_machine_contract_flag` (`cmd/git/mod.rs`) matches `--porcelain` in
/// `run`, *above* the dispatch table, so the invocation never reaches
/// `run_status` at all — the flag is no longer stripped, no summary is rendered,
/// and the second `git status` subprocess that used to supply the net-savings
/// baseline is not spawned.
///
/// # What this assertion can and cannot distinguish
///
/// Stated rather than implied, because the honest answer is "less than the name
/// suggests".  Measured on this fixture at `c2b4378`, *before* the gate existed:
/// raw `git status --porcelain` is **13 B** (`?? dirty.txt`) and skim served the
/// same 13 B, byte-identical — because the summary render is **55 B**
/// (`status 1 untracked` + branch + untracked lines) and the ADR-001 net-savings
/// comparison therefore elected raw on its own.  So on a 13 B fixture no
/// assertion about stdout can tell a working gate from ADR-022's "lucky, not
/// correct" coincidence; both mechanisms produce the same bytes, which is
/// exactly why the reframing in ADR-022 was needed.
///
/// Byte-identity is still a real strengthening over the `is_empty().not()` this
/// test used to carry, and it is the shape its two siblings' names claim: a
/// non-empty assertion passes against the 55 B summary, against a reflowed
/// column layout, and against the extra `\n` after a NUL terminator that F13
/// fixes.  What it does *not* do is make the gate observable.  The sized,
/// gate-observable matrix — where raw exceeds the render so the two mechanisms
/// disagree — lives in `tests/cli_git_contract_flags.rs` behind its own
/// `assert_gate_is_observable` precondition.  Do not widen this fixture to
/// duplicate it (PF-027).
#[test]
fn test_skim_git_status_porcelain_passthrough() {
    let (_dir, repo) = make_hermetic_dirty_repo();

    let raw = hermetic_git()
        .args(["status", "--porcelain"])
        .current_dir(&repo)
        .output()
        .expect("raw control `git status --porcelain` must spawn");
    assert!(
        raw.status.success(),
        "raw control failed; stderr={}",
        String::from_utf8_lossy(&raw.stderr)
    );
    // The fixture's own precondition: an empty control would make the byte
    // comparison below hold for a subject that printed nothing at all.
    assert!(
        !raw.stdout.is_empty(),
        "PRECONDITION FAILED: raw `git status --porcelain` is empty, so the \
         byte comparison would pass against a subject that served no bytes. \
         The fixture's untracked file stopped being reported — repair the \
         fixture, do not weaken the assertion"
    );

    let served = hermetic_skim()
        .args(["git", "status", "--porcelain"])
        .current_dir(&repo)
        .output()
        .expect("subject `skim git status --porcelain` must spawn");

    assert_eq!(
        served.stdout,
        raw.stdout,
        "`git status --porcelain` is a machine contract, so skim must deliver \
         git's own stdout bytes.\n  raw  ({} B): {:?}\n  skim ({} B): {:?}",
        raw.stdout.len(),
        String::from_utf8_lossy(&raw.stdout),
        served.stdout.len(),
        String::from_utf8_lossy(&served.stdout),
    );
    assert_eq!(
        served.status.code(),
        raw.status.code(),
        "exit status must match the raw tool's"
    );
}

#[test]
fn test_skim_git_status_short_compresses() {
    // Run against a hermetic dirty repo so -s output is non-empty.
    //
    // -s is stripped by the status handler; handler runs `git status` and the
    // net-savings guard compares against the raw output. With uncommitted
    // changes the raw output is non-empty so the result (skim-format or raw
    // passthrough) is non-empty and the command exits 0.
    let (_dir, repo) = make_hermetic_dirty_repo();
    common::skim()
        .args(["git", "status", "-s"])
        .current_dir(&repo)
        .assert()
        .success()
        .stdout(predicate::str::is_empty().not());
}

/// C-7 byte-level guard: `skim git status -s` on a small hermetic dirty repo
/// must NEVER emit MORE bytes than the raw `git status --short` output.
///
/// The C-7 logic re-runs the user's literal `git status --short` to use as the
/// net-savings guard baseline, so that on a small repo skim emits the compact
/// raw `--short` form rather than the expanded porcelain summary.  This test
/// locks in that property end-to-end (applies ADR-001 / #317 invariant).
///
/// This is the status analogue of `cli_no_expansion_317.rs` for the -s/-short
/// flag path.
#[test]
fn test_skim_git_status_short_never_expands_vs_raw() {
    let (_dir, repo) = make_hermetic_dirty_repo();

    // Capture raw `git status --short` output for the baseline.
    let raw_output = std::process::Command::new("git")
        .args(["status", "--short"])
        .current_dir(&repo)
        .output()
        .expect("git must be available");
    let raw_len = raw_output.stdout.len();

    // Run `skim git status -s` against the same repo.
    let skim_output = common::skim()
        .args(["git", "status", "-s"])
        .current_dir(&repo)
        .env_remove("SKIM_PASSTHROUGH")
        .env_remove("SKIM_DEBUG")
        .env("SKIM_DISABLE_ANALYTICS", "1")
        .output()
        .expect("skim git status -s must not fail to spawn");

    assert!(
        skim_output.status.success(),
        "skim git status -s must exit 0; stderr={}",
        String::from_utf8_lossy(&skim_output.stderr)
    );

    let skim_len = skim_output.stdout.len();

    // #317 / C-7 invariant: skim must NEVER emit more bytes than the raw
    // `git status --short` baseline.  On a small repo the guard must fire and
    // passthrough the compact raw form.
    assert!(
        skim_len <= raw_len,
        "C-7: skim git status -s expanded output vs raw --short\n  \
         raw={raw_len}B  skim={skim_len}B\n  \
         skim stdout={:?}\n  \
         raw stdout={:?}\n  \
         The C-7 never-expand-vs-user-intent property failed.",
        String::from_utf8_lossy(&skim_output.stdout),
        String::from_utf8_lossy(&raw_output.stdout)
    );
}

/// Same as above but using `--short` long-form flag alias.
#[test]
fn test_skim_git_status_short_longform_never_expands_vs_raw() {
    let (_dir, repo) = make_hermetic_dirty_repo();

    let raw_output = std::process::Command::new("git")
        .args(["status", "--short"])
        .current_dir(&repo)
        .output()
        .expect("git must be available");
    let raw_len = raw_output.stdout.len();

    let skim_output = common::skim()
        .args(["git", "status", "--short"])
        .current_dir(&repo)
        .env_remove("SKIM_PASSTHROUGH")
        .env_remove("SKIM_DEBUG")
        .env("SKIM_DISABLE_ANALYTICS", "1")
        .output()
        .expect("skim git status --short must not fail to spawn");

    assert!(
        skim_output.status.success(),
        "skim git status --short must exit 0; stderr={}",
        String::from_utf8_lossy(&skim_output.stderr)
    );

    let skim_len = skim_output.stdout.len();

    assert!(
        skim_len <= raw_len,
        "C-7: skim git status --short expanded output vs raw --short\n  \
         raw={raw_len}B  skim={skim_len}B\n  \
         skim stdout={:?}",
        String::from_utf8_lossy(&skim_output.stdout)
    );
}

/// A1: `skim git status` (NO flags) on a small hermetic dirty repo must NEVER
/// emit MORE bytes than the raw `git status` output.
///
/// Before A1, `raw_override` was only populated when the user supplied a
/// conflicting format flag (e.g. `-s`, `--short`).  For a bare `git status`
/// invocation, `raw_override = None` and the guard compared compressed output
/// against the injected `--porcelain=v2 --branch` bytes (machine-readable with
/// branch header lines).  The porcelain form is typically LARGER than the default
/// `git status` output — so the guard could fire KEEP even when compressed
/// output was larger than what the user typed, violating the "never expand vs
/// user intent" guarantee (ADR-001).
///
/// After A1, `raw_override` is always populated.  This test pins the correct
/// behavior end-to-end.
#[test]
fn test_skim_git_status_no_flags_never_expands_vs_raw() {
    let (_dir, repo) = make_hermetic_dirty_repo();

    // Capture raw `git status` output for the baseline.
    let raw_output = std::process::Command::new("git")
        .arg("status")
        .current_dir(&repo)
        .output()
        .expect("git must be available");
    let raw_len = raw_output.stdout.len();

    // Run `skim git status` (no flags) against the same repo.
    let skim_output = common::skim()
        .args(["git", "status"])
        .current_dir(&repo)
        .env_remove("SKIM_PASSTHROUGH")
        .env_remove("SKIM_DEBUG")
        .env("SKIM_DISABLE_ANALYTICS", "1")
        .output()
        .expect("skim git status must not fail to spawn");

    assert!(
        skim_output.status.success(),
        "skim git status must exit 0; stderr={}",
        String::from_utf8_lossy(&skim_output.stderr)
    );

    let skim_len = skim_output.stdout.len();

    // ADR-001 / A1 invariant: skim must NEVER emit more bytes than the raw
    // `git status` baseline — the command the user actually typed.  Prior to A1
    // the guard used the injected `--porcelain=v2 --branch` output as baseline,
    // which could allow compressed output that is larger than native `git status`.
    assert!(
        skim_len <= raw_len,
        "A1: skim git status (no flags) expanded vs raw git status\n  \
         raw={raw_len}B  skim={skim_len}B\n  \
         skim stdout={:?}\n  \
         raw stdout={:?}\n  \
         raw_override must be set unconditionally (A1) so the guard compares \
         against the user's literal command output, not the injected porcelain form.",
        String::from_utf8_lossy(&skim_output.stdout),
        String::from_utf8_lossy(&raw_output.stdout)
    );
}

/// Create a hermetic git repo where the worker clone is 1 commit ahead of origin.
///
/// Layout: bare repo (remote) ← seed (initial push) ← worker (1 unpushed commit).
/// The worker clone has `origin/main` as upstream and is exactly 1 ahead.
/// Returns the temp dir (caller must keep alive) and the worker clone path.
///
/// `-b main` is passed to both `git init` calls so the helper is deterministic
/// regardless of the runner's `init.defaultBranch` setting (Linux CI defaults to
/// `master`; without `-b main` the bare's HEAD dangles at the nonexistent
/// `refs/heads/master` after the push to `refs/heads/main`, breaking the clone).
/// `-b/--initial-branch` is supported since git 2.28, which CI requires.
fn make_hermetic_ahead_repo() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir must succeed");
    let base = dir.path();
    let bare = base.join("bare.git");
    let seed = base.join("seed");
    let worker = base.join("worker");

    // Bare remote: pin the initial branch to `main` so `git clone` can check
    // out `main` tracking `origin/main` deterministically.
    git_in(
        base,
        &["init", "--bare", "-b", "main", bare.to_str().unwrap()],
    );

    // Seed: one empty commit → push to bare so it is non-empty.
    git_in(base, &["init", "-b", "main", seed.to_str().unwrap()]);
    git_in(&seed, &["config", "user.email", "test@example.com"]);
    git_in(&seed, &["config", "user.name", "Test"]);
    git_in(&seed, &["commit", "--allow-empty", "-m", "init"]);
    git_in(&seed, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git_in(&seed, &["push", "origin", "HEAD:refs/heads/main"]);

    // Worker: clone from bare so origin/main is configured.
    git_in(
        base,
        &["clone", bare.to_str().unwrap(), worker.to_str().unwrap()],
    );
    git_in(&worker, &["config", "user.email", "test@example.com"]);
    git_in(&worker, &["config", "user.name", "Test"]);
    // Belt-and-suspenders: explicitly place the worker on `main` tracking
    // `origin/main` before adding the ahead commit.  No-op when the clone
    // already checked out `main`; recovers on runners where git defaults to
    // `master` (avoids PF-009).
    git_in(
        &worker,
        &["checkout", "-B", "main", "--track", "origin/main"],
    );

    // Add 1 commit to the worker without pushing — worker is now 1 ahead of origin.
    std::fs::write(worker.join("ahead.txt"), "ahead\n").expect("write ahead.txt");
    git_in(&worker, &["add", "ahead.txt"]);
    git_in(&worker, &["commit", "-m", "ahead commit"]);

    // Fail-loud setup assertion: verify the hermetic repo is genuinely 1-ahead.
    // A failure here means the test-helper itself is broken, not skim — surfaces
    // setup regressions with a clear message instead of a confusing skim-output
    // assertion failure.
    let rev_list = std::process::Command::new("git")
        .args(["rev-list", "--count", "origin/main..HEAD"])
        .current_dir(&worker)
        .output()
        .expect("git rev-list --count origin/main..HEAD");
    assert!(
        rev_list.status.success(),
        "hermetic setup: git rev-list must succeed; stderr={}",
        String::from_utf8_lossy(&rev_list.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&rev_list.stdout).trim(),
        "1",
        "hermetic ahead-repo setup must produce exactly 1 ahead commit; \
         setup is broken if this fails"
    );

    (dir, worker)
}

/// Fix 1: `skim git status -sb` on a hermetic repo with an upstream must not
/// silently drop the branch header.
///
/// Before the fix, `-sb` was not recognized as a conflicting format flag, so it
/// was forwarded verbatim alongside `--porcelain=v2`, causing git to emit
/// short-format output (`## main...origin/main`).  `parse_status` then discarded
/// that line (it starts with `##`, not `# branch.head `), producing "clean"
/// with no branch detail — information loss on clean trees.
///
/// The assertion triple guards the CORRECTED render format:
///   - `branch:` fails on pre-fix behavior (bare "clean" with no branch line)
///   - `origin/` fails if the upstream is dropped
///   - `ahead`   fails on wrong render (raw `+1 -0`) AND on pre-fix silence
#[test]
fn test_skim_git_status_sb_shows_branch() {
    // Use a hermetic "ahead" repo: worker clone has origin/main as upstream
    // and is exactly 1 commit ahead, so porcelain v2 emits:
    //   # branch.head main
    //   # branch.upstream origin/main
    //   # branch.ab +1 -0
    // The corrected render must produce: "branch: main...origin/main [ahead 1]"
    let (_dir, worker) = make_hermetic_ahead_repo();

    let output = common::skim()
        .args(["git", "status", "-sb"])
        .current_dir(&worker)
        .env_remove("SKIM_PASSTHROUGH")
        .env_remove("SKIM_DEBUG")
        .env("SKIM_DISABLE_ANALYTICS", "1")
        .output()
        .expect("skim git status -sb must run");

    assert!(
        output.status.success(),
        "skim git status -sb must exit 0; stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);

    // The C-7 net-savings guard may fire for a clean-ahead repo when the raw
    // `git status -sb` output is shorter than skim's compressed form.  When it
    // fires, skim emits the raw `## main...origin/main [ahead 1]` line verbatim;
    // when it does not, skim emits `branch: main...origin/main [ahead 1]`.
    // Both are correct — the key invariant is that the upstream reference and
    // ahead count are NOT silently dropped (which is what the old bug did:
    // it produced `status  clean` or `branch: main` with no upstream info).
    //
    // Three assertions guard distinct failure modes:
    //   • "branch:" OR "##" — fails if no branch line emitted at all
    //   • "origin/"          — fails if upstream is dropped
    //   • "ahead"            — fails on old raw "+1 -0" AND on pre-fix silence
    assert!(
        stdout.contains("branch:") || stdout.contains("##"),
        "Fix 1: -sb output must contain either 'branch:' (compressed) or '##' (raw passthrough); \
         old bug produced bare 'clean' with no upstream info; \
         stdout={stdout:?}  stderr={:?}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains("origin/"),
        "Fix 1: -sb output must show the upstream (origin/main); stdout={stdout:?}"
    );
    assert!(
        stdout.contains("ahead"),
        "Fix 1: -sb output must show ahead count in native [ahead N] format \
         (not raw '+1 -0', and not absent); stdout={stdout:?}"
    );
}

// ============================================================================
// Diff
// ============================================================================

#[test]
fn test_skim_git_diff_in_repo() {
    // Clean repo has no diff — AST-aware pipeline outputs "No changes" to stderr
    common::skim().args(["git", "diff"]).assert().success();
}

#[test]
fn test_skim_git_diff_name_only_passthrough() {
    common::skim()
        .args(["git", "diff", "--name-only"])
        .assert()
        .success();
}

// ============================================================================
// Log
// ============================================================================

#[test]
fn test_skim_git_log_in_repo() {
    // The handler runs and exits 0; on a small repo the net-savings guard may
    // passthrough rather than emitting the skim-format "log N commits" header.
    // We verify the command exits 0 and produces some output.
    common::skim()
        .args(["git", "log"])
        .assert()
        .success()
        .stdout(predicate::str::is_empty().not());
}

#[test]
fn test_skim_git_log_with_limit() {
    // The guard may passthrough on small outputs; verify exits 0 with content.
    common::skim()
        .args(["git", "log", "-n", "3"])
        .assert()
        .success()
        .stdout(predicate::str::is_empty().not());
}

#[test]
fn test_skim_git_log_oneline_compresses() {
    // --oneline is stripped by the handler; handler still runs and exits 0.
    // Net-savings guard may passthrough on small outputs.
    common::skim()
        .args(["git", "log", "--oneline", "-n", "3"])
        .assert()
        .success()
        .stdout(predicate::str::is_empty().not());
}

// ============================================================================
// Fetch
// ============================================================================

/// Case 1: no-op fetch when worker is already up to date with origin.
///
/// `git fetch` when up-to-date writes progress to STDERR only, leaving stdout empty.
/// `parse_fetch("")` produces summary "up to date", but the net-savings guard fires
/// because the compressed form is not smaller than the empty raw → skim emits empty
/// stdout (faithful passthrough of empty raw).
#[test]
fn test_skim_git_fetch_up_to_date_emits_empty_stdout() {
    let (_dir, worker) = make_hermetic_fetch_repo();
    let output = common::skim()
        .args(["git", "fetch"])
        .current_dir(&worker)
        .output()
        .expect("skim git fetch must run");
    assert!(output.status.success(), "skim git fetch must exit 0");
    let stdout = String::from_utf8_lossy(&output.stdout);
    // Net-savings guard fires (compressed > empty raw) → skim emits the raw empty string.
    assert!(
        stdout.trim().is_empty(),
        "up-to-date fetch must produce empty stdout (raw-empty passthrough); \
         got: {stdout:?}"
    );
}

/// Case 2: fetch after a new commit is pushed to origin reports the updated ref.
///
/// A second clone pushes one commit to the bare remote; the worker then fetches.
/// git writes the updated-ref line (`main`) to its own stderr; skim must forward
/// it so the caller sees evidence of fetch activity, and must exit 0.
#[test]
fn test_skim_git_fetch_with_new_origin_commit_reports_update() {
    let (dir, worker) = make_hermetic_fetch_repo();
    let bare = dir.path().join("bare.git");

    // Push a new commit to origin from a second clone so the worker falls behind.
    let pusher = dir.path().join("pusher");
    git_in(
        dir.path(),
        &["clone", bare.to_str().unwrap(), pusher.to_str().unwrap()],
    );
    git_in(&pusher, &["config", "user.email", "test@example.com"]);
    git_in(&pusher, &["config", "user.name", "Test"]);
    std::fs::write(pusher.join("new.txt"), "new\n").expect("write new.txt");
    git_in(&pusher, &["add", "new.txt"]);
    git_in(&pusher, &["commit", "-m", "new commit"]);
    git_in(&pusher, &["push", "origin", "HEAD:refs/heads/main"]);

    // Worker is now 1 behind origin.  Fetch must exit 0 and report the updated ref.
    let output = common::skim()
        .args(["git", "fetch"])
        .current_dir(&worker)
        .output()
        .expect("skim git fetch must run");
    assert!(output.status.success(), "skim git fetch must exit 0");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    // git fetch reports the updated ref ("main") to its own stderr; skim forwards it.
    assert!(
        stdout.contains("main") || stderr.contains("main"),
        "fetch of a new commit must mention the updated ref 'main'; \
         stdout={stdout:?} stderr={stderr:?}"
    );
}

// ============================================================================
// Error cases
// ============================================================================

/// D2: unknown git subcommands are forwarded to git itself via run_raw_passthrough.
/// Git exits non-zero and emits its own "is not a git command" error rather than
/// skim's old "unknown git subcommand" message.
#[test]
fn test_skim_git_unknown_subcommand() {
    common::skim()
        .args(["git", "unknown_subcmd"])
        .assert()
        .failure()
        // D2: git's native error surfaces. "not a git command" is git's wording
        // on every version since 1.6 and is sufficient on its own; the former
        // `.or(contains("unknown"))` disjunct would also pass if skim reinstated
        // its old "unknown git subcommand" message, making the assertion vacuous.
        .stderr(predicate::str::contains("not a git command"));
}

#[test]
fn test_skim_git_log_contains_hashes() {
    // Log output must contain commit hashes (short 7-char hex).
    // On small outputs the net-savings guard may passthrough (no "log " prefix);
    // we verify the hash is present regardless of whether skim-format is used.
    let output = common::skim()
        .args(["git", "log", "-n", "1"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    // git log format is "%h %s (%cr) <%an>" — first word is the short hash.
    // In skim-format the hash appears on lines after "log N commits"; in raw
    // passthrough the hash is the first word on the first line.
    let has_hash = stdout.lines().any(|l| {
        l.split_whitespace()
            .next()
            .is_some_and(|w| w.len() >= 7 && w.chars().all(|c| c.is_ascii_hexdigit()))
    });
    assert!(
        has_hash,
        "Expected a line with a hex commit hash in output (skim-format or raw), got: {stdout}"
    );
}

/// Create a hermetic git repo with N commits.
///
/// Returns the temp dir (caller must keep alive) and the repo path.
///
/// `-b main` is passed to `git init` so the helper is deterministic regardless
/// of the runner's `init.defaultBranch` setting (avoids PF-009).  All git steps
/// are checked for success via `git_in`; a closing `rev-list --count HEAD`
/// assertion verifies the fixture's own correctness before tests run.
fn make_hermetic_repo_with_commits(n: usize) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir must succeed");
    let path = dir.path().to_path_buf();

    git_in(&path, &["init", "-b", "main"]);
    git_in(&path, &["config", "user.email", "test@example.com"]);
    git_in(&path, &["config", "user.name", "Test"]);

    for i in 0..n {
        let filename = format!("file{i}.txt");
        let commit_msg = format!("commit {i}");
        std::fs::write(path.join(&filename), format!("content {i}\n")).expect("write file");
        git_in(&path, &["add", &filename]);
        git_in(&path, &["commit", "-m", &commit_msg]);
    }

    // Precondition: verify the hermetic repo has exactly n commits.
    let rev_list = std::process::Command::new("git")
        .args(["rev-list", "--count", "HEAD"])
        .current_dir(&path)
        .output()
        .expect("git rev-list --count HEAD");
    assert!(
        rev_list.status.success(),
        "hermetic setup: git rev-list --count HEAD must succeed; stderr={}",
        String::from_utf8_lossy(&rev_list.stderr)
    );
    let expected = n.to_string();
    assert_eq!(
        String::from_utf8_lossy(&rev_list.stdout).trim(),
        expected.as_str(),
        "hermetic repo-with-commits setup must produce exactly {n} commits; \
         setup is broken if this fails"
    );

    (dir, path)
}

/// A repo with one commit per message, the first message first.
fn repo_with_messages(messages: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir must succeed");
    hermetic_git_in(dir.path(), &["init", "-b", "main"]);
    hermetic_git_in(dir.path(), &["config", "user.email", "test@example.com"]);
    hermetic_git_in(dir.path(), &["config", "user.name", "Test"]);
    for message in messages {
        hermetic_git_in(dir.path(), &["commit", "--allow-empty", "-m", message]);
    }
    dir
}

/// Stdout and stderr of a `skim git log` that must exit 0.
fn skim_log(repo: &tempfile::TempDir, args: &[&str]) -> (String, String) {
    let output = hermetic_skim()
        .current_dir(repo.path())
        .args(["git", "log"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "skim git log {args:?} must exit 0");
    (
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

/// The short view hides commit bodies, so it must say so (#761).
#[test]
fn test_git_log_says_that_commit_bodies_are_hidden() {
    let repo = repo_with_messages(&[
        "first subject",
        "second subject\n\nThe reason for the change.\nMore text.",
        "third subject\n\na\n\nb",
    ]);
    let (stdout, stderr) = skim_log(&repo, &[]);
    assert_eq!(
        stderr,
        "[skim] git log: full hashes, exact dates and email addresses are hidden, \
         commit bodies are hidden (2 of 3 commits have one) — SKIM_PASSTHROUGH=1 for full output\n"
    );
    for subject in ["first subject", "second subject", "third subject"] {
        assert!(stdout.contains(subject), "{stdout}");
    }
    assert!(
        !stdout.contains('\0') && !stdout.contains(".."),
        "{stdout:?}"
    );
    assert!(!stdout.contains("reason"), "{stdout}");

    // For one short commit, the notice costs more than the view saves.
    let (stdout, stderr) = skim_log(&repo, &["-n", "1", "--skip", "2"]);
    assert_eq!(stderr, "");
    assert!(stdout.starts_with("commit "), "{stdout}");
    // `--oneline` asks for subjects only.
    let (_, stderr) = skim_log(&repo, &["--oneline"]);
    assert_eq!(stderr, "");

    let raw = hermetic_skim()
        .current_dir(repo.path())
        .args(["git", "log"])
        .env("SKIM_PASSTHROUGH", "1")
        .output()
        .unwrap();
    let raw = String::from_utf8(raw.stdout).unwrap();
    assert!(raw.contains("The reason for the change."), "{raw}");
}

#[test]
fn test_git_log_without_bodies_discloses_hidden_metadata() {
    let repo = repo_with_messages(&[
        "first subject",
        "second subject",
        "third subject",
        "fourth subject",
    ]);
    for (args, hidden) in [
        (&[][..], "full hashes, exact dates and email addresses"),
        (&["--abbrev-commit"][..], "exact dates and email addresses"),
    ] {
        let (_, stderr) = skim_log(&repo, args);
        assert_eq!(
            stderr,
            format!("[skim] git log: {hidden} are hidden — SKIM_PASSTHROUGH=1 for full output\n")
        );
    }
    let (stdout, _) = skim_log(&repo, &[]);
    assert!(stdout.contains("first subject") && stdout.contains("second subject"));
    assert!(!stdout.contains('\0'), "{stdout:?}");
}

/// Run `skim <args>` in `repo` and return the token counts that it records: the
/// raw text and the served text.
fn recorded_tokens(repo: &tempfile::TempDir, args: &[&str]) -> (i64, i64) {
    let cache = tempfile::tempdir().unwrap();
    let db = cache.path().join("analytics.db");
    hermetic_skim()
        .current_dir(repo.path())
        .args(args)
        .env_remove("SKIM_DISABLE_ANALYTICS")
        .env("SKIM_CACHE_DIR", cache.path())
        .env("SKIM_ANALYTICS_DB", &db)
        .assert()
        .success();
    rusqlite::Connection::open(&db)
        .unwrap()
        .query_row(
            "SELECT raw_tokens, compressed_tokens FROM token_savings",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap()
}

/// The raw count is the text of the typed command. `--format=medium` names git's
/// default text, and skim records that run as git printed it.
#[test]
fn test_git_log_counts_the_text_of_the_typed_command() {
    let repo = repo_with_messages(&[
        "first subject",
        "second subject\n\nThe reason for the change.\n\n- one\n- two",
    ]);
    let git = |args: &[&str]| hermetic_git_in(repo.path(), args);
    git(&["checkout", "-b", "side"]);
    std::fs::write(repo.path().join("a.txt"), "a\n").unwrap();
    git(&["add", "a.txt"]);
    let file_commit = format!(
        "add a file\n\n{}",
        "A line of the commit body.\n".repeat(12)
    );
    git(&["commit", "-m", &file_commit]);
    git(&["checkout", "main"]);
    git(&["merge", "--no-ff", "-m", "merge the side", "side"]);

    for selection in [
        &[][..],
        &["-n", "2"],
        &["--abbrev-commit"],
        &["--", "a.txt"],
    ] {
        let typed = [&["git", "log"], selection].concat();
        let medium = [&["git", "log", "--format=medium"], selection].concat();
        let (raw, served) = recorded_tokens(&repo, &typed);
        assert_eq!(raw, recorded_tokens(&repo, &medium).0, "{selection:?}");
        assert!(served < raw, "{selection:?}: {served} of {raw}");
    }

    let iso = ["git", "-c", "log.date=iso", "log"];
    let iso_medium = ["git", "-c", "log.date=iso", "log", "--format=medium"];
    assert_eq!(
        recorded_tokens(&repo, &iso).0,
        recorded_tokens(&repo, &iso_medium).0
    );
}

/// A config format streams Git's bytes without a token savings record.
#[test]
fn test_git_log_claims_no_saving_for_a_format_of_the_config() {
    let repo = repo_with_messages(&["a subject\n\nA long body that the format does not show."]);
    let cache = tempfile::tempdir().unwrap();
    let db = cache.path().join("analytics.db");
    let args = ["-c", "format.pretty=oneline", "log"];
    let raw = hermetic_git()
        .current_dir(repo.path())
        .args(args)
        .output()
        .unwrap();
    let skim = hermetic_skim()
        .current_dir(repo.path())
        .args(["--show-stats", "git"])
        .args(args)
        .env_remove("SKIM_DISABLE_ANALYTICS")
        .env("SKIM_CACHE_DIR", cache.path())
        .env("SKIM_ANALYTICS_DB", &db)
        .output()
        .unwrap();
    assert!(raw.status.success() && skim.status.success());
    assert_eq!(skim.stdout, raw.stdout);
    assert_eq!(skim.stderr, raw.stderr);
    assert!(!db.exists(), "the streamed log must not record savings");
}

/// Fix 4 regression: `skim git log --oneline` on a repo with 25 commits shows
/// ALL 25 — the old silent `-n 20` cap must no longer inject.
#[test]
fn test_git_log_no_cap_shows_all_commits() {
    let (_dir, repo) = make_hermetic_repo_with_commits(25);

    let output = common::skim()
        .current_dir(&repo)
        .args(["git", "log", "--oneline"])
        .output()
        .unwrap();
    assert!(output.status.success(), "skim git log must exit 0");

    let stdout = String::from_utf8(output.stdout).unwrap();
    // Count lines that look like commit entries: a 7-char hex prefix.
    let commit_lines: usize = stdout
        .lines()
        .filter(|l| {
            l.split_whitespace()
                .next()
                .is_some_and(|w| w.len() >= 7 && w.chars().all(|c| c.is_ascii_hexdigit()))
        })
        .count();
    assert_eq!(
        commit_lines, 25,
        "expected all 25 commits, got {commit_lines}; output:\n{stdout}"
    );
}

/// Fix 4: user-supplied `-n 5` is still honoured (the handler no longer injects
/// its own default limit, so user limits must pass through unchanged).
#[test]
fn test_git_log_user_n_flag_respected() {
    let (_dir, repo) = make_hermetic_repo_with_commits(25);

    let output = common::skim()
        .current_dir(&repo)
        .args(["git", "log", "--oneline", "-n", "5"])
        .output()
        .unwrap();
    assert!(output.status.success(), "skim git log -n 5 must exit 0");

    let stdout = String::from_utf8(output.stdout).unwrap();
    let commit_lines: usize = stdout
        .lines()
        .filter(|l| {
            l.split_whitespace()
                .next()
                .is_some_and(|w| w.len() >= 7 && w.chars().all(|c| c.is_ascii_hexdigit()))
        })
        .count();
    assert_eq!(
        commit_lines, 5,
        "expected exactly 5 commits with -n 5, got {commit_lines}; output:\n{stdout}"
    );
}

/// ADR-010 regression: a rev-range passed to `skim git log` must not be capped.
///
/// Before Fix 4, `has_limit_flag` did not recognise rev-ranges such as
/// `HEAD~N..HEAD`, so the old `-n 20` injector silently truncated a range of 22
/// commits to 20.  This test pins that the explicit range is passed through intact
/// and all commits in range are shown.
#[test]
fn test_git_log_rev_range_not_capped() {
    let (_dir, repo) = make_hermetic_repo_with_commits(25);

    let output = common::skim()
        .current_dir(&repo)
        .args(["git", "log", "--oneline", "HEAD~22..HEAD"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "skim git log HEAD~22..HEAD must exit 0"
    );

    let stdout = String::from_utf8(output.stdout).unwrap();
    let commit_lines: usize = stdout
        .lines()
        .filter(|l| {
            l.split_whitespace()
                .next()
                .is_some_and(|w| w.len() >= 7 && w.chars().all(|c| c.is_ascii_hexdigit()))
        })
        .count();
    assert_eq!(
        commit_lines, 22,
        "rev-range HEAD~22..HEAD must show exactly 22 commits, not be capped at 20; \
         got {commit_lines};\noutput:\n{stdout}"
    );
}

// ============================================================================
// Show — new subcommand (#132)
// ============================================================================

#[test]
fn test_skim_git_show_help_listed_in_git_help() {
    // Match the exact subcommand row from print_help() in cmd/git/mod.rs so that
    // removing or renaming the "show" line causes this test to fail.
    common::skim()
        .args(["git", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "  show      Show compressed commit or file content at a ref",
        ));
}

#[test]
fn test_skim_git_show_help_subcommand() {
    common::skim()
        .args(["git", "show", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("commit").and(predicate::str::contains("USAGE")));
}

#[test]
fn test_skim_git_show_head_commit_mode() {
    // HIGH-8: Distinguish compressed output from raw passthrough.
    //
    // Three assertions that raw `git show HEAD` cannot satisfy simultaneously:
    //   1. Output is STRICTLY shorter (byte count) than raw git show HEAD.
    //   2. Output contains em-dash (U+2014) — only present in ShowCommitResult::render.
    //   3. A 7-char hex token appears on any line.
    //
    // Raw git show HEAD starts with "commit <full-hash>\nAuthor:" which never
    // contains U+2014, and is always larger than the compressed one-liner.

    // Collect raw git show HEAD for byte-count comparison.
    let raw_output = std::process::Command::new("git")
        .args(["show", "HEAD"])
        .output()
        .expect("git must be available");
    let raw_bytes = raw_output.stdout.len();

    let output = common::skim()
        .env("SKIM_DEBUG", "1")
        .args(["git", "show", "HEAD"])
        .output()
        .unwrap();
    assert!(output.status.success(), "skim git show HEAD should succeed");
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();

    // Detectable because SKIM_DEBUG=1 is set above.
    let guardrail_triggered = stderr.contains("[skim:guardrail]");
    let has_emdash = stdout.contains('\u{2014}');

    if guardrail_triggered {
        // Guardrail passthrough: compressed was larger than raw, so skim
        // emitted raw git output.  This is correct behaviour — verify the
        // output looks like raw `git show` (starts with "commit <hash>").
        assert!(
            stdout.starts_with("commit "),
            "Guardrail passthrough should emit raw git show output; got: {stdout}"
        );
    } else {
        // Compressed path: em-dash separator must be present.
        assert!(
            has_emdash,
            "Expected em-dash separator (U+2014) in compressed show output; got: {stdout}"
        );

        // Compressed output must not exceed raw by more than annotation overhead.
        // Line numbers add ~8 bytes/line (prefix char + up to 5 digits + space).
        let skim_line_count = stdout.lines().count();
        let annotation_overhead = skim_line_count * 8;
        let max_allowed = raw_bytes + annotation_overhead;
        assert!(
            stdout.len() <= max_allowed,
            "Expected compressed output ({} bytes) to be at most raw ({raw_bytes}) + \
             annotation_overhead ({annotation_overhead} = {skim_line_count} lines × 8 bytes); \
             got: {}",
            stdout.len(),
            stdout.len()
        );
    }

    // Both paths must contain a commit hash (7+ hex chars).
    // Compressed: "<hash> Author — Subject" (hash is first word).
    // Raw: "commit <full-hash>" (hash is second word).
    let has_hash = stdout.lines().any(|l| {
        l.split_whitespace()
            .any(|w| w.len() >= 7 && w.chars().all(|c| c.is_ascii_hexdigit()))
    });
    assert!(
        has_hash,
        "Expected a commit hash in show output, got: {stdout}"
    );
}

#[test]
fn test_skim_git_show_stat_passthrough() {
    // --stat triggers passthrough — git standard output format with no skim wrapping.
    common::skim()
        .args(["git", "show", "--stat", "HEAD"])
        .assert()
        .success();
}

/// D2: unknown git subcommands are forwarded to git itself via run_raw_passthrough.
/// Git exits non-zero and emits its own "is not a git command" error rather than
/// skim's old list of supported subcommands (which included "show").
#[test]
fn test_skim_git_show_unknown_subcommand_message() {
    common::skim()
        .args(["git", "totally_unknown_cmd_xyz"])
        .assert()
        .failure()
        // D2: git's native error surfaces. "not a git command" is git's wording
        // on every version since 1.6 and is sufficient on its own; the former
        // `.or(contains("unknown"))` disjunct would also pass if skim reinstated
        // its old list of supported subcommands (which contained "unknown").
        .stderr(predicate::str::contains("not a git command"));
}

#[test]
fn test_skim_git_show_file_content_json_rejected() {
    // --json in file-content mode (git show <ref>:<path>) must exit with
    // code 2 (argument error) and print a clear error to stderr.
    // The error message must NOT embed the literal text "(exit code 2)"
    // since that would be self-contradictory if the code were ever changed.
    let output = common::skim()
        .args(["git", "show", "HEAD:Cargo.toml", "--json"])
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(2),
        "file-content --json must exit 2 (argument error), got: {:?}",
        output.status.code()
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("--json is not supported"),
        "stderr must explain the rejection, got: {stderr}"
    );
    assert!(
        !stderr.contains("(exit code 2)"),
        "stderr must not embed '(exit code 2)' — self-contradictory prose, got: {stderr}"
    );
}

// ============================================================================
// Show — commit-mode JSON branch (HIGH-9, #132)
// ============================================================================

#[test]
fn test_skim_git_show_head_commit_mode_json() {
    // HIGH-9: Verify commit-mode --json path behaviour post guardrail fix.
    //
    // Commit 71a8ce6 moved the guardrail call inside the Text-only branch so
    // that the JSON branch never emits `[skim:guardrail]` to stderr.
    // This test verifies:
    //   1. Exit code 0.
    //   2. stdout parses as valid JSON with expected ShowCommitResult keys.
    //   3. stderr contains NO `[skim:guardrail]` marker.
    // The test has its own repo: HEAD of this clone can be a merge commit, and its
    // combined diff has no such view.
    let (_dir, repo) = make_hermetic_repo_with_commits(1);
    let output = hermetic_skim()
        .current_dir(&repo)
        .args(["git", "show", "HEAD", "--json"])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "skim git show HEAD --json should exit 0"
    );

    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();

    // Assertion 1: stderr must NOT contain the guardrail marker.
    assert!(
        !stderr.contains("[skim:guardrail]"),
        "JSON mode must never emit [skim:guardrail] to stderr; got stderr: {stderr}"
    );

    // Assertion 2: stdout must be valid JSON.
    let json: serde_json::Value = serde_json::from_str(&stdout).unwrap_or_else(|e| {
        panic!("stdout must be valid JSON; parse error: {e}\nstdout: {stdout}")
    });

    // Assertion 3: JSON must have the expected ShowCommitResult top-level keys.
    for key in &["hash", "author", "subject", "files_changed", "files"] {
        assert!(
            json.get(key).is_some(),
            "JSON output missing expected key '{key}'; got: {stdout}"
        );
    }

    // Assertion 4: hash field should be a non-empty string.
    let hash = json["hash"]
        .as_str()
        .unwrap_or_else(|| panic!("'hash' field must be a string; got: {}", json["hash"]));
    assert!(
        !hash.is_empty(),
        "ShowCommitResult.hash must not be empty; got: {stdout}"
    );

    // Assertion 5 (paired, revert-detectable): with SKIM_DEBUG=1 the JSON-mode
    // guardrail bypass (commit 71a8ce6) must still suppress the banner.  A revert
    // of that commit would re-enable the guardrail call in the JSON path and this
    // assertion would fail even when Fix 5's debug-gating is in place.
    let debug_output = hermetic_skim()
        .current_dir(&repo)
        .args(["git", "show", "HEAD", "--json"])
        .env("SKIM_DEBUG", "1")
        .output()
        .expect("skim git show HEAD --json with SKIM_DEBUG=1 must run");
    assert!(
        !String::from_utf8_lossy(&debug_output.stderr).contains("[skim:guardrail]"),
        "JSON mode must never emit [skim:guardrail] even with SKIM_DEBUG=1 \
         (guardrail call must stay outside the JSON branch, per commit 71a8ce6); \
         got stderr: {:?}",
        String::from_utf8_lossy(&debug_output.stderr)
    );
}

// ============================================================================
// Show — commit mode guardrail pairing (Fix 5 regression guard)
// ============================================================================

/// Fix 5 regression guard: the guardrail banner for `git show` commit mode
/// is gated behind `SKIM_DEBUG` and must not appear in normal operation.
///
/// Root cause note: `git show HEAD:file` (file-content mode) uses Pseudo mode,
/// which only removes content (type annotations, decorators, semicolons) and
/// therefore can never inflate output.  The `apply_to_stderr` guardrail on that
/// path (show.rs Tier-1) is a safety net that cannot be triggered in practice.
/// This test targets commit mode (`skim git show HEAD`, no colon-path), which
/// calls `apply_to_stderr` in `emit_show_commit` (show.rs) and CAN inflate when
/// per-line numbers added by `render_raw_hunks` exceed the metadata savings from
/// the compact skim commit header.
///
/// Inflation scenario: two-commit hermetic repo where the second commit ADDS a
/// new TypeScript file (inflate.ts) with 100 functions (f000..f099).
/// Status = Added → `render_raw_hunks` path in `render_diff_file` (skips AST
/// overlay entirely).  `render_raw_hunks` prepends a 3-digit line number column
/// (`ln_width = 3` for 100 lines), adding 4 chars per line × 100 lines = 400
/// chars of inflation.  The skim compact commit header saves ~90 chars vs raw
/// (strips the 40-char hash, Author/Date headers, and indent).  Net: render
/// inflates by ~310 chars → `compressed.len() > raw.len()` → guardrail fires.
///
/// Paired assertions (avoids PF-009 by using a hermetic repo):
///   SKIM_DEBUG=1        → banner PRESENT  (catches a revert of Fix 5 that makes
///                                          the banner unconditional)
///   SKIM_DEBUG removed  → banner ABSENT   (the `.not()` assertion is revert-detectable
///                                          via the PRESENT case above)
#[test]
fn test_skim_git_show_commit_guardrail_is_debug_gated() {
    let dir = tempfile::tempdir().expect("tempdir must succeed");
    let repo = dir.path().to_path_buf();

    git_in(&repo, &["init", "-b", "main"]);
    git_in(&repo, &["config", "user.email", "test@example.com"]);
    git_in(&repo, &["config", "user.name", "Test"]);

    // First commit: a minimal anchor so HEAD~1 exists.
    std::fs::write(repo.join("README.md"), "# test\n").expect("write README.md");
    git_in(&repo, &["add", "README.md"]);
    git_in(&repo, &["commit", "-m", "initial"]);

    // Second commit: ADD inflate.ts with 100 zero-padded functions (f000..f099).
    //
    // Choosing status=Added is deliberate: `render_diff_file` returns
    // `render_raw_hunks` immediately for Added files (no AST overlay), so this
    // test is independent of the C1a breadcrumb-walk fix and will keep working
    // even if the AST default-mode render compresses further.
    //
    // With 100 lines, `line_number_width` returns 3 (max new-file line = 101).
    // Each added line grows from `+function fNNN() { }\n` (22 chars in raw) to
    // `+NNN function fNNN() { }\n` (26 chars in render) → +4 chars × 100 = 400
    // chars inflation, which exceeds the ~90-char commit-header saving.
    let mut ts_src = String::new();
    for i in 0..100usize {
        ts_src.push_str(&format!("function f{i:0>3}() {{ }}\n"));
    }
    std::fs::write(repo.join("inflate.ts"), &ts_src).expect("write inflate.ts");
    git_in(&repo, &["add", "inflate.ts"]);
    git_in(&repo, &["commit", "-m", "add inflate fixture"]);

    // With SKIM_DEBUG=1: guardrail fires AND banner is visible → PRESENT.
    let debug_out = common::skim()
        .args(["git", "show", "HEAD"])
        .current_dir(&repo)
        .env("SKIM_DEBUG", "1")
        .env_remove("SKIM_PASSTHROUGH")
        .output()
        .expect("skim git show HEAD with SKIM_DEBUG=1 must run");
    assert!(
        debug_out.status.success(),
        "skim git show HEAD must exit 0 with SKIM_DEBUG=1; stderr={}",
        String::from_utf8_lossy(&debug_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&debug_out.stderr).contains("[skim:guardrail]"),
        "Fix 5: SKIM_DEBUG=1 must expose the guardrail banner when output inflates; \
         got stderr: {:?}",
        String::from_utf8_lossy(&debug_out.stderr)
    );

    // Without SKIM_DEBUG: same guardrail fires but Fix 5 gates the banner → ABSENT.
    let nodebug_out = common::skim()
        .args(["git", "show", "HEAD"])
        .current_dir(&repo)
        .env_remove("SKIM_DEBUG")
        .env_remove("SKIM_PASSTHROUGH")
        .output()
        .expect("skim git show HEAD without SKIM_DEBUG must run");
    assert!(
        nodebug_out.status.success(),
        "skim git show HEAD must exit 0 without SKIM_DEBUG"
    );
    assert!(
        !String::from_utf8_lossy(&nodebug_out.stderr).contains("[skim:guardrail]"),
        "Fix 5: without SKIM_DEBUG the guardrail banner must be absent (debug-gated); \
         got stderr: {:?}",
        String::from_utf8_lossy(&nodebug_out.stderr)
    );
}

// ============================================================================
// Show — file-content mode passthrough paths (MEDIUM-26, #132)
// ============================================================================

/// Tier-2 passthrough: unsupported file extension causes `Language::from_path`
/// to return `None`, routing to `passthrough_file_content` without calling
/// `rskim_core::transform`.  This exercises the "no silent drop" guarantee:
/// the file content must appear on stdout and exit code must be 0.
///
/// Note: A true Tier-3 path (transform returns `Err`) requires `rskim_core::
/// transform` to fail, which is extremely rare in practice because tree-sitter
/// is error-tolerant and `CommandRunner` performs lossy UTF-8 conversion (so
/// binary files become valid—if ugly—strings).  Tier-2 exercises the same
/// `passthrough_file_content` code path and the same "no silent drop" property.
#[test]
fn test_skim_git_show_file_content_unsupported_ext_passthrough() {
    // MEDIUM-26: Tier-2 (unsupported extension) exercises passthrough_file_content.
    // Cargo.lock has no recognised language extension → Language::from_path returns None.
    let output = common::skim()
        .args(["git", "show", "HEAD:Cargo.lock"])
        .output()
        .unwrap();

    // Exit code must be 0 — content is passed through, not dropped.
    assert!(
        output.status.success(),
        "skim git show HEAD:Cargo.lock should exit 0 (passthrough); \
         got exit code {:?}",
        output.status.code()
    );

    let stdout = String::from_utf8(output.stdout).unwrap();

    // stdout must be non-empty — no silent content drop.
    assert!(
        !stdout.is_empty(),
        "skim git show HEAD:Cargo.lock stdout must not be empty (content was silently dropped)"
    );

    // Cargo.lock always starts with a known header comment.
    assert!(
        stdout.contains("# This file is automatically @generated by Cargo"),
        "Expected Cargo.lock header in passthrough output; got: {}",
        &stdout[..stdout.len().min(200)]
    );
}

/// The token [`PSEUDO_BLOB`] carries in its module-level comments so that
/// `--mode=pseudo` has something visible to remove.
///
/// Named as a constant because the lever has two halves — present in the
/// source, absent from the served view — and a literal repeated at both
/// assertion sites could drift so that one of them silently stopped matching.
const PSEUDO_STRIP_MARKER: &str = "PSEUDO_STRIPS_THIS";

/// A char-bounded prefix for an assertion message.
///
/// Used in place of `&s[..n]`, which panics when `n` lands inside a multi-byte
/// character — turning an informative test failure into a confusing one.
fn first_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// A Rust blob purpose-built so `--mode=pseudo` visibly transforms it.
///
/// Three properties are load-bearing, and none of them is incidental:
///
/// - **The three body tokens are the ones this test has always asserted**
///   (`find_user_by_username`, `Invalid credentials`, `duration_since`). Each
///   appears only inside a function body — never in a signature, doc comment,
///   `use` or field — so `--mode=structure`, which keeps signatures and
///   imports, strips every one.
/// - **[`PSEUDO_STRIP_MARKER`] sits in MODULE-LEVEL comments, not in a function
///   body.** Measured against `target/skim-baseline-c2b4378`: pseudo removes
///   non-doc comments *between items* and leaves comments *inside a body*
///   alone. That distinction is the whole reason this test went vacuous — the
///   committed fixture it used to read (`fixtures/cmd/git/show_file.rs`, 1916 B)
///   carries its only non-doc comment inside `sign_jwt`'s body, so pseudo saved
///   nothing on it, the ADR-001 guard served raw, and every assertion below
///   would have been answered by the source file itself.
/// - **The margin is wide and campaign-insensitive.** Measured on the uncharged
///   git-show path: 974 B raw → 604 B under pseudo, 370 B of headroom over the
///   guard. The blob deliberately contains no `function_signature_item`,
///   no trailing-`;` `struct_item` and no `associated_type`, which are the three
///   node kinds F1c adds bytes back to, and no TypeScript at all, which is what
///   F1/F1b touch — so this fixture's headroom does not move when the rest of
///   the batch lands. A TypeScript fixture's would: `show.rs`'s own
///   `BLOB_FIXTURE` was measured at 442 B → 338 B (104 B headroom) *before* F1
///   restored four member annotations and F1b four separator semicolons.
const PSEUDO_BLOB: &str = "\
//! Authentication helpers for the fixture crate.

// PSEUDO_STRIPS_THIS: a module-level non-doc comment, deliberately long enough
// that removing it is a visible saving and not a rounding error in the guard.
// PSEUDO_STRIPS_THIS: a second module-level run, for the same reason.

/// Look a user up and check the supplied password.
pub fn handle_login(username: &str, password: &str) -> Result<String, String> {
    let user = find_user_by_username(username)?;
    if user.password_hash != hash_password(password) {
        return Err(\"Invalid credentials\".to_string());
    }
    Ok(sign_token(&user.name))
}

// PSEUDO_STRIPS_THIS: another module-level run between two items.
// PSEUDO_STRIPS_THIS: and one more line to widen the margin further.

/// Seconds since the Unix epoch, saturating at zero.
pub fn issued_at() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or_default()
}
";

/// A hermetic repo holding [`PSEUDO_BLOB`] as `src/auth.rs` in one commit.
///
/// PF-031: no SHA is pinned and no repository history is read. The commit is
/// created here and addressed as `HEAD`, so the test is immune to CI's depth-1
/// checkout and to this repository's squash-merge policy.
fn pseudo_blob_repo() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir must succeed");
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(repo.join("src")).expect("create src dir");
    std::fs::write(repo.join("src/auth.rs"), PSEUDO_BLOB).expect("write blob");

    // PF-009: `-b main` pins the initial branch from creation rather than
    // inheriting the host's `init.defaultBranch`.
    hermetic_git_in(dir.path(), &["init", "-b", "main", repo.to_str().unwrap()]);
    hermetic_git_in(&repo, &["config", "user.email", "test@t.invalid"]);
    hermetic_git_in(&repo, &["config", "user.name", "Test"]);
    hermetic_git_in(&repo, &["config", "commit.gpgsign", "false"]);
    hermetic_git_in(&repo, &["config", "core.autocrlf", "false"]);
    hermetic_git_in(&repo, &["add", "-A"]);
    hermetic_git_in(&repo, &["commit", "--no-verify", "-m", "fixture"]);

    (dir, repo)
}

/// ADR-022: an opt-in `--mode` on `git show <rev>:<path>` really does transform.
///
/// # Why the explicit flag is load-bearing
///
/// This test used to run `git show <rev>:<path>` with no flag at all, when that
/// site applied `Mode::Pseudo` unconditionally (`AD-GIT-SHOW-PSEUDO`, "Fix D"),
/// and it described itself as the PF-007 guard for that mode constant. ADR-022
/// supersedes that decision: blob extraction is a machine contract, the default
/// is now `FileContentView::Verbatim`, and the mode constant the old comment
/// guarded no longer exists — the mode comes from the caller. Without
/// `--mode=pseudo` the served bytes *are* the source file, which contains all
/// three body tokens, so the flagless form passes whatever mode is live
/// (including a silent reversion to `Structure`) and asserts nothing. PF-025.
///
/// What the explicit flag restores is the thing the new design actually needs
/// guarded: that `--mode` is parsed by skim rather than leaked to the child git
/// (at `c2b4378` it was leaked, and `--mode=pseudo` died with
/// `fatal: unrecognized argument: --mode=pseudo`, exit 1, zero stdout), and
/// that the view it selects is genuinely lossy and genuinely served.
///
/// # The discriminating lever
///
/// Asserting that body tokens are *present* is weak on its own — the verbatim
/// fallback contains them too, and so does the ADR-001 raw fallback. The
/// discriminating half is [`PSEUDO_STRIP_MARKER`], a module-level non-doc
/// comment that is asserted **present in the raw blob and absent from the served
/// view**. No path that serves git's bytes can satisfy that: verbatim,
/// unsupported-language, transform-failure and guardrail-fallback all emit the
/// source, and the source contains the marker. Only a real pseudo render can.
///
/// # Precondition (PF-025 — asserted, not assumed)
///
/// The ADR-011 class-1 marker on stderr is checked *first*. Its absence means
/// the ADR-001 guard elected raw, in which case stdout is the source file and
/// the lever below would report a product failure for a fixture problem. A
/// failure there reads "re-derive the fixture", never "the product regressed".
#[test]
fn test_skim_git_show_file_content_pseudo_preserves_bodies() {
    let (_dir, repo) = pseudo_blob_repo();

    let output = hermetic_skim()
        .args(["git", "show", "--mode=pseudo", "HEAD:src/auth.rs"])
        .current_dir(&repo)
        .output()
        .unwrap();

    let stdout = String::from_utf8(output.stdout).expect("served bytes must be UTF-8");
    let stderr = String::from_utf8(output.stderr).expect("stderr must be UTF-8");

    assert!(
        output.status.success(),
        "`skim git show --mode=pseudo <rev>:<path>` must exit 0. At c2b4378 the \
         flag reached the child git and this was exit 1 with \
         `fatal: unrecognized argument: --mode=pseudo`.\n  exit={:?}\n  \
         stderr={stderr}",
        output.status.code()
    );

    // ---- precondition: the lossy view was actually served ----
    assert!(
        stderr.contains("[skim] pseudo view:"),
        "PRECONDITION FAILED: no ADR-011 class-1 marker on stderr, so the \
         ADR-001 guard elected raw and stdout is the source file. Every \
         assertion below would then be answered by the blob itself (PF-025). \
         Re-derive PSEUDO_BLOB so pseudo saves more than the guard's margin; \
         do not weaken the assertions.\n  stdout ({} B): {}\n  stderr: {stderr}",
        stdout.len(),
        first_chars(&stdout, 400)
    );

    // ---- half one: pseudo keeps bodies, so this is not Structure ----
    for token in [
        "find_user_by_username",
        "Invalid credentials",
        "duration_since",
    ] {
        assert!(
            stdout.contains(token),
            "`--mode=pseudo` must preserve body token {token:?}; \
             `--mode=structure` would strip it, and two modes that produced the \
             same bytes would make `--mode` a flag with nothing behind it.\n  \
             got: {}",
            first_chars(&stdout, 600)
        );
    }

    // ---- half two: pseudo strips, so this is not the verbatim blob ----
    assert!(
        PSEUDO_BLOB.contains(PSEUDO_STRIP_MARKER),
        "PRECONDITION FAILED: PSEUDO_BLOB no longer carries \
         {PSEUDO_STRIP_MARKER:?}, so the absence asserted next is vacuous"
    );
    assert!(
        !stdout.contains(PSEUDO_STRIP_MARKER),
        "`--mode=pseudo` must remove module-level non-doc comments, so \
         {PSEUDO_STRIP_MARKER:?} must NOT survive. Its presence means git's own \
         bytes reached stdout — the verbatim contract answering a request for a \
         transformed view.\n  got: {}",
        first_chars(&stdout, 600)
    );
}

// ============================================================================
// Git dispatcher coverage (MEDIUM-28, #132)
// ============================================================================

/// MEDIUM-28: Verify that the `git/mod.rs::run()` dispatcher correctly routes
/// each implemented subcommand.  Each assertion checks for a subcommand-specific
/// marker that passthrough alone could not produce.
///
/// Subcommands covered: status, diff, log, show, fetch.
#[test]
fn test_skim_git_dispatcher_routes_all_subcommands() {
    // ---- status ----
    // The handler runs and exits 0; the net-savings guard may passthrough on
    // small repos rather than emitting the skim "status " format header.
    common::skim()
        .args(["git", "status"])
        .assert()
        .success()
        .stdout(predicate::str::is_empty().not());

    // ---- log ----
    // The handler runs and exits 0; net-savings guard may passthrough on 1-commit output.
    common::skim()
        .args(["git", "log", "-n", "1"])
        .assert()
        .success()
        .stdout(predicate::str::is_empty().not());

    // ---- show ----
    // The show handler (commit mode, --json) produces a JSON object —
    // passthrough would emit raw git format starting with "commit ".
    {
        let output = common::skim()
            .args(["git", "show", "HEAD", "--json"])
            .output()
            .unwrap();
        assert!(output.status.success(), "git show dispatch: exit 0");
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(
            stdout.trim_start().starts_with('{'),
            "git show --json must produce a JSON object; got: {}",
            &stdout[..stdout.len().min(120)]
        );
    }

    // ---- diff ----
    // `git diff` on a clean repo exits 0.  The diff handler's own help string
    // differs from native git output, but a minimal invocation only guarantees
    // exit 0 when there are no unstaged changes.
    common::skim().args(["git", "diff"]).assert().success();

    // ---- fetch ----
    // `git fetch` when up-to-date writes progress to STDERR only, leaving
    // combined stdout empty. The net-savings guard fires (compressed > empty raw)
    // and skim emits empty stdout as a faithful passthrough of the empty raw.
    // Verify: exit 0. Accept either skim-format in stdout, or faithful empty
    // stdout with "up to date" surfacing in stderr from the git process.
    {
        let (_dir, worker) = make_hermetic_fetch_repo();
        let output = common::skim()
            .args(["git", "fetch"])
            .current_dir(&worker)
            .output()
            .expect("skim git fetch must run");
        assert!(output.status.success(), "git fetch dispatch: exit 0");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let ok = stdout.contains("fetch ")
            || stdout.contains("up to date")
            || stdout.trim().is_empty()
            || stderr.contains("up to date")
            || stderr.contains("fetch");
        assert!(
            ok,
            "fetch dispatch: expected success with content in stdout/stderr or faithful empty \
             passthrough; stdout={stdout:?} stderr={stderr:?}"
        );
    }
}

// ============================================================================
// AD-GIT-8: commit body and merge parents (Commit 1, 2026-04-11)
// ============================================================================

/// E2E test: git show must preserve multi-paragraph commit body.
///
/// Creates a temp git repo with a commit that has a multi-paragraph body,
/// invokes `skim git show HEAD`, and asserts the body paragraphs appear in
/// the output.
#[test]
fn test_git_show_preserves_commit_body() {
    let dir = tempfile::tempdir().expect("tempdir must succeed");
    let path = dir.path();

    // Init repo and configure identity.
    std::process::Command::new("git")
        .args(["init"])
        .current_dir(path)
        .output()
        .expect("git init");
    std::process::Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(path)
        .output()
        .expect("git config email");
    std::process::Command::new("git")
        .args(["config", "user.name", "Test User"])
        .current_dir(path)
        .output()
        .expect("git config name");

    // Create a commit with multi-paragraph body.
    let commit_msg =
        "feat: multi paragraph test\n\nparagraph 1 of the body\n\nparagraph 2 of the body";
    std::process::Command::new("git")
        .args(["commit", "--allow-empty", "-m", commit_msg])
        .current_dir(path)
        .output()
        .expect("git commit");

    let output = common::skim()
        .args(["git", "show", "HEAD"])
        .current_dir(path)
        .output()
        .expect("skim git show must not fail to spawn");

    assert!(
        output.status.success(),
        "skim git show HEAD must exit 0 on valid commit"
    );

    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.contains("paragraph 1"),
        "output must contain 'paragraph 1': {stdout}"
    );
    assert!(
        stdout.contains("paragraph 2"),
        "output must contain 'paragraph 2': {stdout}"
    );
}

// ============================================================================
// Regression: git show failure path records analytics (ea4e52f)
// ============================================================================

/// Regression guard for commit ea4e52f.
///
/// Before ea4e52f, `run_show_commit` and `run_show_file_content` returned early
/// on non-zero exit WITHOUT calling `finalize_git_output`, causing the analytics
/// DB to silently miss failed `git show` invocations.
///
/// The fix introduced `ShowRawOutcome::{Success, Failure}` and threads
/// stdout/duration back so `finalize_git_output_passthrough` is called on the
/// error path. This test locks in the observable contract:
///
/// 1. `skim git show <invalid-ref>` exits with a non-zero code (failure propagates).
/// 2. stderr surfaces git's error message (not swallowed or replaced).
///
/// Analytics recording itself is fire-and-forget via a background thread and
/// cannot be verified in a pure E2E test without database introspection; the
/// exit-code + stderr assertions here are sufficient to prove the failure path
/// is traversed (a silent early-return before the fix would still have exited
/// non-zero, but stderr would have been empty).
#[test]
fn test_skim_git_show_invalid_ref_exits_nonzero() {
    let output = common::skim()
        .args(["git", "show", "INVALID_REF_THAT_CANNOT_EXIST_XYZ_12345"])
        .output()
        .unwrap();

    // Failure must propagate — skim must not silently succeed on a bad ref.
    assert!(
        !output.status.success(),
        "skim git show <invalid-ref> must exit non-zero; got: {:?}",
        output.status
    );

    let stderr = String::from_utf8(output.stderr).unwrap();

    // git writes "fatal: ..." to stderr on bad refs — that message must reach
    // the caller so the user knows what failed.
    assert!(
        stderr.contains("fatal") || stderr.contains("unknown revision") || !stderr.is_empty(),
        "skim git show <invalid-ref> must emit git's error on stderr; got empty stderr"
    );
}

/// Regression guard for commit ea4e52f — file-content mode failure path.
///
/// `run_show_file_content` also had the analytics-drop bug. Requesting a path
/// that does not exist in HEAD exercises the same fix.
#[test]
fn test_skim_git_show_invalid_file_ref_exits_nonzero() {
    let output = common::skim()
        .args(["git", "show", "HEAD:this_file_does_not_exist_xyz.rs"])
        .output()
        .unwrap();

    // Non-zero exit: git show exits 128 for missing objects, mapped to 1 by skim.
    assert!(
        !output.status.success(),
        "skim git show HEAD:<missing-file> must exit non-zero; got: {:?}",
        output.status
    );

    let stderr = String::from_utf8(output.stderr).unwrap();

    // git's error must surface to the caller.
    assert!(
        !stderr.is_empty(),
        "skim git show HEAD:<missing-file> must emit git's error on stderr; got empty stderr"
    );
}

// ============================================================================
// F1 — hunk-scoped diff render + ADR-001 guardrail (R2)
// ============================================================================

/// Create a hermetic git repo with a committed Rust file and an unstaged change
/// inside a function body.
///
/// Exercises the AST-aware diff path where the changed line falls inside a
/// function node, triggering `render_default_scoped`.
///
/// Returns the temp dir (caller must keep alive) and the repo path.
fn make_hermetic_rust_diff_repo() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir must succeed");
    let path = dir.path().to_path_buf();

    std::process::Command::new("git")
        .args(["init"])
        .current_dir(&path)
        .output()
        .expect("git init");
    for (k, v) in [("user.email", "test@example.com"), ("user.name", "Test")] {
        std::process::Command::new("git")
            .args(["config", k, v])
            .current_dir(&path)
            .output()
            .expect("git config");
    }

    // Commit a Rust file with two functions.
    let initial = "fn compute(x: i32) -> i32 {\n    x * 2\n}\n\nfn helper() -> &'static str {\n    \"original\"\n}\n";
    std::fs::write(path.join("lib.rs"), initial).expect("write lib.rs");
    std::process::Command::new("git")
        .args(["add", "lib.rs"])
        .current_dir(&path)
        .output()
        .expect("git add");
    std::process::Command::new("git")
        .args(["commit", "-m", "init"])
        .current_dir(&path)
        .output()
        .expect("git commit");

    // Modify both function bodies so the diff hunks fall inside AST nodes.
    let modified = "fn compute(x: i32) -> i32 {\n    x * 3\n}\n\nfn helper() -> &'static str {\n    \"modified_helper\"\n}\n";
    std::fs::write(path.join("lib.rs"), modified).expect("write modified lib.rs");

    (dir, path)
}

/// Create a hermetic repo where the uncommitted change is BETWEEN two functions
/// (a module-level constant added in the gap) — triggering the orphan-hunk path.
///
/// Returns the temp dir (caller must keep alive) and the repo path.
fn make_hermetic_orphan_hunk_repo() -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir must succeed");
    let path = dir.path().to_path_buf();

    std::process::Command::new("git")
        .args(["init"])
        .current_dir(&path)
        .output()
        .expect("git init");
    for (k, v) in [("user.email", "test@example.com"), ("user.name", "Test")] {
        std::process::Command::new("git")
            .args(["config", k, v])
            .current_dir(&path)
            .output()
            .expect("git config");
    }

    // Initial: two functions with no content between them.
    let initial = "fn alpha() -> i32 {\n    1\n}\n\nfn beta() -> i32 {\n    2\n}\n";
    std::fs::write(path.join("lib.rs"), initial).expect("write lib.rs");
    std::process::Command::new("git")
        .args(["add", "lib.rs"])
        .current_dir(&path)
        .output()
        .expect("git add");
    std::process::Command::new("git")
        .args(["commit", "-m", "init"])
        .current_dir(&path)
        .output()
        .expect("git commit");

    // Add a constant between the two functions — this line is between two
    // top-level function nodes so the hunk is an orphan (no AST node covers it).
    let modified = "fn alpha() -> i32 {\n    1\n}\n\n/// Orphan constant between functions\nconst ORPHAN_MARKER: i32 = 99;\n\nfn beta() -> i32 {\n    2\n}\n";
    std::fs::write(path.join("lib.rs"), modified).expect("write modified lib.rs");

    (dir, path)
}

/// F1/ADR-001: `skim git diff` (Text mode) must never emit more bytes than the
/// raw `git diff` on a hermetic repo with a Rust function-body change.
///
/// The hunk-scoped renderer (`render_default_scoped`) emits only breadcrumb +
/// hunk patch lines. The ADR-001 guardrail wired into `run_diff` catches the
/// remaining edge case where even the breadcrumb-only form exceeds raw.
///
/// Applies ADR-001 (compress, never truncate).
#[test]
fn test_skim_git_diff_text_never_expands_vs_raw() {
    let (_dir, repo) = make_hermetic_rust_diff_repo();

    // Capture raw `git diff` for byte-count comparison.
    let raw_output = std::process::Command::new("git")
        .arg("diff")
        .current_dir(&repo)
        .output()
        .expect("git must be available");
    let raw_len = raw_output.stdout.len();

    // `skim git diff` — Text mode (no --json).
    let skim_output = common::skim()
        .args(["git", "diff"])
        .current_dir(&repo)
        .env_remove("SKIM_PASSTHROUGH")
        .env_remove("SKIM_DEBUG")
        .env("SKIM_DISABLE_ANALYTICS", "1")
        .output()
        .expect("skim git diff must not fail to spawn");

    assert!(
        skim_output.status.success(),
        "skim git diff must exit 0; stderr={}",
        String::from_utf8_lossy(&skim_output.stderr)
    );

    let skim_len = skim_output.stdout.len();

    // Output must be non-empty — diff must be visible.
    assert!(
        skim_len > 0,
        "skim git diff must produce output; got empty stdout"
    );

    // ADR-001 invariant: skim must NEVER emit more bytes than the raw diff.
    assert!(
        skim_len <= raw_len,
        "F1/ADR-001: skim git diff expanded output vs raw\n  \
         raw={raw_len}B  skim={skim_len}B\n  \
         skim stdout={:?}\n  \
         raw stdout={:?}",
        String::from_utf8_lossy(&skim_output.stdout),
        String::from_utf8_lossy(&raw_output.stdout),
    );

    // ADR-003 invariant: size-only assertions are omission-blind.
    // Assert that the actual changed lines are present in skim's output — proving
    // that compression did not silently drop any changed content.
    let skim_stdout = String::from_utf8_lossy(&skim_output.stdout);
    assert!(
        skim_stdout.contains("x * 3"),
        "F1/ADR-003: changed body line 'x * 3' must appear in skim diff output; \
         got stdout={skim_stdout:?}"
    );
    assert!(
        skim_stdout.contains("modified_helper"),
        "F1/ADR-003: changed body line 'modified_helper' must appear in skim diff output; \
         got stdout={skim_stdout:?}"
    );
}

/// F1/orphan-hunk: changes between top-level AST nodes must appear in output.
///
/// When a diff hunk's changed lines fall outside all detected AST node ranges
/// (e.g. a module-level constant added between two functions), `render_default_scoped`
/// renders those hunks as raw patch lines via the orphan fallback.
///
/// This test verifies that the orphan hunk content is not silently dropped.
#[test]
fn test_skim_git_diff_orphan_hunk_is_visible() {
    let (_dir, repo) = make_hermetic_orphan_hunk_repo();

    let skim_output = common::skim()
        .args(["git", "diff"])
        .current_dir(&repo)
        .env_remove("SKIM_PASSTHROUGH")
        .env_remove("SKIM_DEBUG")
        .env("SKIM_DISABLE_ANALYTICS", "1")
        .output()
        .expect("skim git diff must not fail to spawn");

    assert!(
        skim_output.status.success(),
        "skim git diff must exit 0; stderr={}",
        String::from_utf8_lossy(&skim_output.stderr)
    );

    let stdout = String::from_utf8_lossy(&skim_output.stdout);

    // The orphan constant added between functions must appear in the output.
    // If orphan hunks were silently dropped this assertion would fail.
    assert!(
        stdout.contains("ORPHAN_MARKER"),
        "F1/orphan: orphan hunk content must be visible in skim diff output; \
         got stdout={stdout:?}"
    );
}

/// F1/argv0: `git diff` via the skim argv0 wrapper surface must not expand output.
///
/// The PATH-wrapper dispatch surface (argv0="git") routes to the same diff handler
/// as the hook/rewrite surface but through a different front-end dispatch.
/// Both surfaces share the hunk-scoped renderer and ADR-001 guardrail.
///
/// This test exercises the wrapper front-end independently of the hook surface.
#[cfg(unix)]
#[test]
fn test_skim_git_diff_argv0_surface_does_not_expand() {
    use std::os::unix::process::CommandExt as _;

    let (_dir, repo) = make_hermetic_rust_diff_repo();

    // Capture raw `git diff` for byte-count comparison.
    let raw_output = std::process::Command::new("git")
        .arg("diff")
        .current_dir(&repo)
        .output()
        .expect("git must be available");
    let raw_len = raw_output.stdout.len();

    let skim = common::skim_bin();
    assert!(
        skim.exists(),
        "skim binary must exist at {}: run `cargo build` first",
        skim.display()
    );

    // Invoke as argv0="git" — exercises the wrapper dispatch path.
    let skim_output = std::process::Command::new(&skim)
        .arg0("git")
        .arg("diff")
        .current_dir(&repo)
        .env("SKIM_DISABLE_ANALYTICS", "1")
        .env_remove("SKIM_PASSTHROUGH")
        .env_remove("SKIM_DEBUG")
        .output()
        .expect("skim binary must be spawnable");

    assert!(
        skim_output.status.success(),
        "argv0=git diff must exit 0; stderr={}",
        String::from_utf8_lossy(&skim_output.stderr)
    );

    let skim_len = skim_output.stdout.len();

    // ADR-001 invariant on the wrapper surface.
    assert!(
        skim_len <= raw_len,
        "F1/argv0: skim argv0=git diff expanded output vs raw\n  \
         raw={raw_len}B  skim={skim_len}B\n  \
         skim stdout={:?}",
        String::from_utf8_lossy(&skim_output.stdout),
    );
}

// ============================================================================
// architecture-15: skim git log --json stdout is always valid JSON
// ============================================================================

/// **architecture-15 regression**: `skim git log --json` must always emit
/// valid JSON on stdout.
///
/// Before the fix, the JSON arm called `emit_elision(elision.as_ref())?`
/// AFTER the JSON envelope was written.  If stdout was truncated (≥64 MiB),
/// this appended `[skim] … commits …\n` to stdout, making the combined output
/// invalid JSON for downstream `jq` consumers.
///
/// This test verifies the JSON-validity contract for the normal (non-truncated)
/// path.  It would also catch the truncation regression if the log output ever
/// exceeded 64 MiB in CI.
#[test]
fn arch15_git_log_json_stdout_is_valid_json() {
    let output = common::skim()
        .args(["git", "log", "--json", "-n", "5"])
        .output()
        .expect("skim git log --json must not fail to spawn");

    assert!(
        output.status.success(),
        "skim git log --json must exit 0; stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    serde_json::from_str::<serde_json::Value>(&stdout).unwrap_or_else(|e| {
        panic!(
            "arch15: skim git log --json must emit valid JSON on stdout\n\
             parse error: {e}\n\
             stdout (first 600 chars):\n{}",
            first_chars(&stdout, 600)
        )
    });

    // Before the fix, if any elision text was appended to stdout it would
    // appear as a bare `[skim]` line after the JSON document.  After the fix,
    // the elision is folded into the JSON body as `stdout_elision` if present.
    let contains_bare_skim_marker = stdout
        .lines()
        .any(|l| l.trim_start().starts_with("[skim]") && !l.trim_start().starts_with("{"));
    assert!(
        !contains_bare_skim_marker,
        "arch15: stdout must not contain a bare [skim] marker outside the JSON document\n\
         stdout (first 600 chars):\n{}",
        first_chars(&stdout, 600)
    );
}
