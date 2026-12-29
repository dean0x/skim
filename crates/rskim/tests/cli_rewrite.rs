//! Integration tests for `skim rewrite` subcommand (#43).
//!
//! Tests the end-to-end CLI behavior of the rewrite engine, covering
//! standard prefix rewrites, env vars, cargo toolchain, compound commands,
//! git skip-flags, suggest mode, stdin mode, and cat/head/tail handlers.

use predicates::prelude::*;
use std::fs;
use tempfile::TempDir;
mod common;

/// A skim command whose rewrite verdicts are a function of the tokens alone.
///
/// `try_rewrite`'s Step 2b declines to rewrite `<tool> …` when nothing named
/// `<tool>` can be spawned (#317, PF-038), which makes an unadorned
/// `common::skim` verdict a function of the host: on the machine this helper
/// was added on, about half
/// of the programs the rule table names resolve nowhere.  Routing every
/// invocation in this file through [`common::rewrite_stub_path`] makes the
/// verdicts identical on every host — including for tools not exercised here
/// yet, so a test added later inherits the guarantee instead of silently
/// becoming host-dependent.
///
/// `go test ./...` is one site that needs it.
fn skim_cmd() -> assert_cmd::Command {
    let mut cmd = common::skim();
    cmd.env("PATH", common::rewrite_stub_path());
    cmd
}

// ============================================================================
// Standard rewrites
// ============================================================================

#[test]
fn test_rewrite_cargo_test_with_separator() {
    skim_cmd()
        .args(["rewrite", "cargo", "test", "--", "--nocapture"])
        .assert()
        .success()
        .stdout(predicate::str::contains("skim cargo test -- --nocapture"));
}

#[test]
fn test_rewrite_ls_no_match() {
    // NOTE: bare `ls` now matches the catch-all rule (B.1) added in v2.5.1 and
    // IS rewritten to `skim ls` (v2.8.0 flat dispatch: was `skim file ls`).  Updated from the original no-match expectation.
    skim_cmd()
        .args(["rewrite", "ls"])
        .assert()
        .success()
        .stdout(predicate::str::contains("skim"));
}

#[test]
fn test_rewrite_cargo_build() {
    skim_cmd()
        .args(["rewrite", "cargo", "build"])
        .assert()
        .success()
        .stdout(predicate::str::contains("skim cargo build"));
}

#[test]
fn test_rewrite_go_test_with_path() {
    skim_cmd()
        .args(["rewrite", "go", "test", "./..."])
        .assert()
        .success()
        .stdout(predicate::str::contains("skim go test ./..."));
}

#[test]
fn test_rewrite_pytest_with_flag() {
    skim_cmd()
        .args(["rewrite", "pytest", "-v"])
        .assert()
        .success()
        .stdout(predicate::str::contains("skim pytest -v"));
}

// ============================================================================
// Env vars
// ============================================================================

#[test]
fn test_rewrite_with_env_var() {
    skim_cmd()
        .args(["rewrite", "RUST_LOG=debug", "cargo", "test"])
        .assert()
        .success()
        .stdout(predicate::str::contains("RUST_LOG=debug skim cargo test"));
}

// ============================================================================
// Cargo toolchain
// ============================================================================

/// #317: a cargo toolchain override bails — exit 1 (Unhandled), no rewrite.
///
/// INVERTED.  This test formerly asserted `success()` plus stdout containing
/// `skim cargo test +nightly`, pinning the defect: the toolchain was stripped to
/// find the subcommand and re-appended after it, where `cargo test` takes it as
/// the `[TESTNAME]` libtest filter — "ok. 0 passed; … filtered out", exit 0, on
/// the default toolchain.  rustup honours `+toolchain` only as cargo's first
/// argument, so there is no position for it in a rewrite; #317 takes the bail.
#[test]
fn test_rewrite_cargo_toolchain_nightly_bails() {
    skim_cmd()
        .args(["rewrite", "cargo", "+nightly", "test"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains("skim").not());
}

/// #317: an env-var prefix does not hide the toolchain from the bail.
///
/// INVERTED for the same reason as the test above (it asserted
/// `RUST_LOG=debug skim cargo test +nightly`).  The env-first ordering it also
/// covered is asserted without a toolchain by `test_rewrite_with_env_var`.
#[test]
fn test_rewrite_env_var_with_toolchain_bails() {
    skim_cmd()
        .args(["rewrite", "RUST_LOG=debug", "cargo", "+nightly", "test"])
        .assert()
        .code(1)
        .stdout(predicate::str::contains("skim").not());
}

// ============================================================================
// Compound commands (#45)
// ============================================================================

#[test]
fn test_rewrite_compound_and_and() {
    // Both segments should be rewritten
    skim_cmd()
        .args(["rewrite", "cargo", "test", "&&", "cargo", "build"])
        .assert()
        .success()
        .stdout(predicate::str::contains("skim cargo test"))
        .stdout(predicate::str::contains("&&"))
        .stdout(predicate::str::contains("skim cargo build"));
}

#[test]
fn test_rewrite_compound_pipe_never_rewritten() {
    // #317 (user-approved): pipe expressions are never rewritten — exit 1.
    skim_cmd()
        .arg("rewrite")
        .write_stdin("cargo test | head\n")
        .assert()
        .failure()
        .stdout(predicate::str::is_empty());
}

#[test]
fn test_rewrite_compound_semicolon() {
    skim_cmd()
        .args(["rewrite", "cargo", "test", ";", "echo", "done"])
        .assert()
        .success()
        .stdout(predicate::str::contains("skim cargo test"))
        .stdout(predicate::str::contains(";"))
        .stdout(predicate::str::contains("echo done"));
}

#[test]
fn test_rewrite_compound_bail_on_subshell() {
    // $( triggers bail — exit 1
    skim_cmd()
        .arg("rewrite")
        .write_stdin("$(command) && cargo test\n")
        .assert()
        .failure();
}

#[test]
fn test_rewrite_compound_suggest_mode() {
    // Suggest mode should include compound: true for compound commands
    skim_cmd()
        .args([
            "rewrite",
            "--suggest",
            "cargo",
            "test",
            "&&",
            "cargo",
            "build",
        ])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"match\":true"))
        .stdout(predicate::str::contains("\"compound\":true"));
}

// ============================================================================
// Compound commands — additional coverage (#77)
// ============================================================================

#[test]
fn test_rewrite_compound_or_or() {
    // || operator should work in integration tests
    skim_cmd()
        .arg("rewrite")
        .write_stdin("cargo test || echo fail\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("skim cargo test"))
        .stdout(predicate::str::contains("||"))
        .stdout(predicate::str::contains("echo fail"));
}

#[test]
fn test_rewrite_compound_no_spaces_around_operator() {
    // Operators without surrounding spaces (e.g., cargo test&&cargo build)
    skim_cmd()
        .arg("rewrite")
        .write_stdin("cargo test&&cargo build\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("skim cargo test"))
        .stdout(predicate::str::contains("&&"))
        .stdout(predicate::str::contains("skim cargo build"));
}

#[test]
fn test_rewrite_compound_escaped_quotes() {
    // Escaped double quotes inside a quoted string should not break splitting
    skim_cmd()
        .arg("rewrite")
        .write_stdin("echo \"say \\\"hello\\\"\" && cargo test\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("skim cargo test"));
}

#[test]
fn test_rewrite_compound_mixed_pipe_and_sequential() {
    // Mixed pipe + sequential: ANY top-level pipe makes the whole expression
    // pass through untouched (#317) — exit 1.
    skim_cmd()
        .arg("rewrite")
        .write_stdin("cargo test && cargo build | head\n")
        .assert()
        .failure()
        .stdout(predicate::str::is_empty());
}

#[test]
fn test_rewrite_compound_bail_on_variable_expansion() {
    // ${ triggers bail — exit 1
    skim_cmd()
        .arg("rewrite")
        .write_stdin("${CARGO:-cargo} test && echo done\n")
        .assert()
        .failure();
}

// ============================================================================
// Shell redirects (GRANITE #530)
// ============================================================================

#[test]
fn test_rewrite_redirect_stderr_to_stdout() {
    skim_cmd()
        .arg("rewrite")
        .write_stdin("cargo test 2>&1\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("skim cargo test 2>&1"));
}

#[test]
fn test_rewrite_redirect_stderr_to_stdout_pipe() {
    // #317: pipes never rewrite — redirects in the producer are preserved
    // implicitly because the ORIGINAL command runs unchanged.
    skim_cmd()
        .arg("rewrite")
        .write_stdin("cargo test 2>&1 | head\n")
        .assert()
        .failure()
        .stdout(predicate::str::is_empty());
}

#[test]
fn test_rewrite_redirect_stderr_to_stdout_compound() {
    skim_cmd()
        .arg("rewrite")
        .write_stdin("cargo test 2>&1 && cargo build\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("skim cargo test 2>&1"))
        .stdout(predicate::str::contains("&&"))
        .stdout(predicate::str::contains("skim cargo build"));
}

#[test]
fn test_rewrite_redirect_stderr_to_devnull() {
    skim_cmd()
        .arg("rewrite")
        .write_stdin("cargo test 2>/dev/null\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("skim cargo test 2>/dev/null"));
}

/// D2 (#370): stdout redirected to a file must bail — skim would interpose and
/// the file would contain skim's summary instead of the tool's raw bytes.
/// CLI bail contract: `.failure()` + empty stdout.
#[test]
fn test_rewrite_redirect_stdout_to_file() {
    skim_cmd()
        .arg("rewrite")
        .write_stdin("cargo test > output.txt\n")
        .assert()
        .failure()
        .stdout(predicate::str::is_empty());
}

/// D2 (#370): `&>` (both-streams redirect) to a file must also bail.
/// CLI bail contract: `.failure()` + empty stdout.
#[test]
fn test_rewrite_redirect_both_to_file() {
    skim_cmd()
        .arg("rewrite")
        .write_stdin("cargo test &> output.txt\n")
        .assert()
        .failure()
        .stdout(predicate::str::is_empty());
}

/// D2 (#370): `> out.json` (redirect of an API reply) must bail. Verifies the
/// motivating bug from the issue.
#[test]
fn test_rewrite_redirect_stdout_json_file() {
    skim_cmd()
        .arg("rewrite")
        .write_stdin("curl https://api.example.com/x > out.json\n")
        .assert()
        .failure()
        .stdout(predicate::str::is_empty());
}

/// D2 (#370): `>> out.json` (append redirect) must also bail.
#[test]
fn test_rewrite_redirect_stdout_json_append() {
    skim_cmd()
        .arg("rewrite")
        .write_stdin("curl https://api.example.com/x >> out.json\n")
        .assert()
        .failure()
        .stdout(predicate::str::is_empty());
}

// ============================================================================
// D2 (#370) — false-negative bail cases (applies PF-004)
//
// INVARIANT (both surfaces): stdout → regular file ⇒ raw tool bytes, not a
// skim summary.  Enforced by two independent detectors (avoids PF-002 drift):
//   Rewrite surface: stdout_redirected_to_file() in compound.rs — CLI bails
//     with exit 1 + empty stdout (this section + hook equivalents in
//     cli_e2e_rewrite.rs: test_hook_redirect_fd2x_bails,
//     test_hook_redirect_backslash_desync_bails).
//   Wrapper surface: stdout_should_serve_raw() in main.rs — passes raw bytes
//     through; tested in cli_wrapper_argv0.rs
//     (argv0_wrapper_stdout_file_passes_raw_bytes and
//     argv0_ls_wrapper_stdout_pipe_compresses).
// ============================================================================

/// D2 (#370) false-negative fix 1b: `>&2x` routes both streams to file `2x`
/// — NOT an fd-dup.  Only `>&<all-digits>` (e.g. `>&2`) and `>&-` are fd-dups;
/// `>&2x` has a non-digit suffix and is a file redirect that must bail.
/// CLI bail contract: exit 1 + empty stdout (avoids PF-004 false-negative).
#[test]
fn test_rewrite_redirect_fd_dup_with_trailing_char_bails() {
    skim_cmd()
        .arg("rewrite")
        .write_stdin("cmd >&2x\n")
        .assert()
        .failure()
        .stdout(predicate::str::is_empty());
}

/// D2 (#370) false-negative fix 1a: a backslash-escaped single quote (`\'`)
/// outside quotes must not open a quoting context; the `>` appearing between
/// two `\'` markers is a real stdout redirect and must bail.
/// CLI bail contract: exit 1 + empty stdout (avoids PF-004 false-negative).
#[test]
fn test_rewrite_redirect_backslash_desync_bails() {
    skim_cmd()
        .arg("rewrite")
        .write_stdin("grep x\\' file > out z\\'z\n")
        .assert()
        .failure()
        .stdout(predicate::str::is_empty());
}

#[test]
fn test_rewrite_redirect_git_with_skip_flags() {
    // Redirect must not trigger skip_if_flag_prefix (--porcelain, --stat, etc.)
    skim_cmd()
        .arg("rewrite")
        .write_stdin("git status 2>&1\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("skim git status 2>&1"));
}

// ============================================================================
// Git with skip flags (AD-RW-4: --stat and --format/--pretty removed from skip list)
// ============================================================================

/// `git log --format=...` now rewrites (AD-RW-4: --format removed from skip list).
/// The log handler detects --format via user_has_flag and passthroughs to git.
#[test]
fn test_rewrite_git_log_format_rewrites() {
    skim_cmd()
        .args(["rewrite", "git", "log", "--format=%H"])
        .assert()
        .success()
        .stdout(predicate::str::contains("skim git log --format=%H"));
}

#[test]
fn test_rewrite_git_status_success() {
    skim_cmd()
        .args(["rewrite", "git", "status"])
        .assert()
        .success()
        .stdout(predicate::str::contains("skim git status"));
}

/// `git diff --stat` now rewrites (AD-RW-4: --stat removed from skip list).
/// The diff handler detects --stat via user_has_flag and passthroughs to git.
#[test]
fn test_rewrite_git_diff_stat_rewrites() {
    skim_cmd()
        .args(["rewrite", "git", "diff", "--stat"])
        .assert()
        .success()
        .stdout(predicate::str::contains("skim git diff --stat"));
}

/// `git diff --staged` rewrites after engine strict-match fix (AD-RW-1).
#[test]
fn test_rewrite_git_diff_staged_rewrites() {
    skim_cmd()
        .args(["rewrite", "git", "diff", "--staged"])
        .assert()
        .success()
        .stdout(predicate::str::contains("skim git diff --staged"));
}

/// `git diff --name-only` rewrites (AD-RW-4: --name-only removed from skip list).
#[test]
fn test_rewrite_git_diff_name_only_rewrites() {
    skim_cmd()
        .args(["rewrite", "git", "diff", "--name-only"])
        .assert()
        .success()
        .stdout(predicate::str::contains("skim git diff --name-only"));
}

/// `git show HEAD` rewrites (new rule, AD-GIT-5).
#[test]
fn test_rewrite_git_show_rewrites() {
    skim_cmd()
        .args(["rewrite", "git", "show", "HEAD"])
        .assert()
        .success()
        .stdout(predicate::str::contains("skim git show HEAD"));
}

/// `git show HEAD:src/main.rs` rewrites (new rule, AD-GIT-5).
#[test]
fn test_rewrite_git_show_file_content_rewrites() {
    skim_cmd()
        .args(["rewrite", "git", "show", "HEAD:src/main.rs"])
        .assert()
        .success()
        .stdout(predicate::str::contains("skim git show HEAD:src/main.rs"));
}

/// `git worktree list` is AlreadyCompact (AD-RW-2/AD-RW-3): exits 0 and prints original.
#[test]
fn test_rewrite_git_worktree_list_already_compact() {
    skim_cmd()
        .args(["rewrite", "git", "worktree", "list"])
        .assert()
        .success()
        .stdout(predicate::str::contains("git worktree list"));
}

/// `git worktree list --porcelain` is also AlreadyCompact (prefix match).
#[test]
fn test_rewrite_git_worktree_list_porcelain_already_compact() {
    skim_cmd()
        .args(["rewrite", "git", "worktree", "list", "--porcelain"])
        .assert()
        .success()
        .stdout(predicate::str::contains("git worktree list --porcelain"));
}

/// Compound: `git worktree list && git show HEAD` → ack segment passes through,
/// show segment is rewritten (AD-RW-2 compound behavior uses original try_rewrite_compound).
#[test]
fn test_rewrite_compound_worktree_list_and_git_show() {
    skim_cmd()
        .arg("rewrite")
        .write_stdin("git worktree list && git show HEAD\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("skim git show HEAD"));
}

// ============================================================================
// Suggest mode
// ============================================================================

#[test]
fn test_suggest_mode_match() {
    skim_cmd()
        .args(["rewrite", "--suggest", "cargo", "test"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"match\":true"))
        .stdout(predicate::str::contains("\"category\":\"test\""));
}

#[test]
fn test_suggest_mode_no_match() {
    // NOTE: bare `ls` now matches the catch-all rule (B.1, v2.5.1) — use `echo`
    // as a stable non-rewritable example.
    skim_cmd()
        .args(["rewrite", "--suggest", "echo", "hello"])
        .assert()
        .success()
        .stdout(predicate::str::contains("\"match\":false"));
}

// ============================================================================
// Stdin mode
// ============================================================================

#[test]
fn test_rewrite_stdin_cargo_test() {
    skim_cmd()
        .arg("rewrite")
        .write_stdin("cargo test\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("skim cargo test"));
}

// ============================================================================
// cat / head / tail
// ============================================================================

/// #757: `cat` of a code file has no rewrite, so the agent gets the exact bytes.
/// The other segments of a compound still rewrite.
#[test]
fn test_rewrite_cat_code_file_is_not_rewritten() {
    for command in [
        "cat src/main.rs",
        "cat -s file.ts",
        "cat b.ts a.ts",
        "cat README.md file.ts",
        "cat file.ts | cat",
        "FOO=1 cat file.ts",
    ] {
        skim_cmd()
            .args(["rewrite", command])
            .assert()
            .failure()
            .stdout("");
    }
    skim_cmd()
        .args(["rewrite", "cat file.ts && git status"])
        .assert()
        .success()
        .stdout("cat file.ts && skim git status\n");
}

/// A rewritten `cat` keeps the origin tag, so the execution path can emit a
/// transparency marker when the view differs from raw bytes. Several files keep
/// their typed mode, so no default output bound applies.
#[test]
fn test_rewrite_cat_keeps_declaration_prose_and_data_reads() {
    for (command, expected) in [
        (
            "cat types.d.ts",
            "SKIM_REWRITTEN_FROM=cat skim types.d.ts --mode=structure\n",
        ),
        (
            "cat -s b.md a.json",
            "SKIM_REWRITTEN_FROM=cat skim b.md a.json --mode=pseudo\n",
        ),
    ] {
        skim_cmd()
            .args(["rewrite", command])
            .assert()
            .success()
            .stdout(expected);
    }
}

#[test]
fn test_rewrite_cat_line_numbers_rejected() {
    skim_cmd()
        .args(["rewrite", "cat", "-n", "file.d.ts"])
        .assert()
        .failure();
}

#[test]
fn test_rewrite_head_with_count() {
    skim_cmd()
        .args(["rewrite", "head", "-20", "file.ts"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--max-lines"))
        .stdout(predicate::str::contains("20"));
}

#[test]
fn test_rewrite_head_n_space() {
    skim_cmd()
        .args(["rewrite", "head", "-n", "50", "file.py"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--max-lines"))
        .stdout(predicate::str::contains("50"));
}

#[test]
fn test_rewrite_tail_with_count() {
    skim_cmd()
        .args(["rewrite", "tail", "-20", "file.rs"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--last-lines"))
        .stdout(predicate::str::contains("20"));
}

#[test]
fn test_rewrite_tail_non_code_rejected() {
    skim_cmd()
        .args(["rewrite", "tail", "-20", "data.csv"])
        .assert()
        .failure();
}

#[test]
fn test_rewrite_cat_non_code_rejected() {
    skim_cmd()
        .args(["rewrite", "cat", "data.csv"])
        .assert()
        .failure();
}

// ============================================================================
// Nextest
// ============================================================================

#[test]
fn test_rewrite_nextest() {
    skim_cmd()
        .args(["rewrite", "cargo", "nextest", "run"])
        .assert()
        .success()
        .stdout(predicate::str::contains("skim cargo nextest"));
}

// ============================================================================
// Suggest mode + stdin
// ============================================================================

#[test]
fn test_suggest_mode_stdin_match() {
    skim_cmd()
        .args(["rewrite", "--suggest"])
        .write_stdin("cargo test\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("\"match\":true"));
}

#[test]
fn test_suggest_mode_stdin_no_match() {
    // NOTE: bare `ls` now matches the catch-all rule (B.1, v2.5.1) — use `echo`
    // as a stable non-rewritable example.
    skim_cmd()
        .args(["rewrite", "--suggest"])
        .write_stdin("echo hello\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("\"match\":false"));
}

// ============================================================================
// Help
// ============================================================================

#[test]
fn test_rewrite_help() {
    skim_cmd()
        .args(["rewrite", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("skim rewrite"))
        .stdout(predicate::str::contains("--suggest"));
}

#[test]
fn test_rewrite_short_help() {
    skim_cmd()
        .args(["rewrite", "-h"])
        .assert()
        .success()
        .stdout(predicate::str::contains("skim rewrite"));
}

// ============================================================================
// Task 1 regression: find/ps pipe-source exclusion (AD-RW-2)
// ============================================================================

/// `find . | head` must NOT be rewritten on the pipe source — raw output is
/// consumed by `head` and rewriting would break the pipeline.  (AD-RW-2)
#[test]
fn test_find_pipe_not_rewritten() {
    skim_cmd()
        .arg("rewrite")
        .write_stdin("find . -name foo | head\n")
        .assert()
        .failure(); // exit 1 = Unhandled (pipe source excluded)
}

/// `ps aux | head` must NOT be rewritten on the pipe source. (AD-RW-2)
#[test]
fn test_ps_pipe_not_rewritten() {
    skim_cmd()
        .arg("rewrite")
        .write_stdin("ps aux | head\n")
        .assert()
        .failure(); // exit 1 = Unhandled (pipe source excluded)
}

/// Standalone `find . -name foo` (no pipe) SHOULD still be rewritten.
#[test]
fn test_find_standalone_rewritten() {
    skim_cmd()
        .arg("rewrite")
        .write_stdin("find . -name foo\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("skim find"));
}

/// Standalone `ps aux` (no pipe) SHOULD still be rewritten.
#[test]
fn test_ps_standalone_rewritten() {
    skim_cmd()
        .arg("rewrite")
        .write_stdin("ps aux\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("skim ps aux"));
}

/// `grep` and `rg` stay as typed, alone and in a pipeline.
#[test]
fn test_grep_and_rg_are_not_rewritten() {
    for command in [
        "grep -rn x src",
        "grep -r x src",
        "grep x file",
        "rg x",
        "grep x file | cat",
        "rg x | head",
    ] {
        skim_cmd()
            .arg("rewrite")
            .write_stdin(command)
            .assert()
            .code(1)
            .stdout("");
    }
}

/// The other segments of a compound command change as without the search.
#[test]
fn test_grep_segment_stays_as_typed_in_a_compound_command() {
    skim_cmd()
        .arg("rewrite")
        .write_stdin("cargo test && grep x file")
        .assert()
        .success()
        .stdout("skim cargo test && grep x file\n");
}

/// `find . || echo fail` — `||` is NOT a pipe, so `find` IS rewritten.
/// Pipe-source exclusion only applies to `|`, not `||` or `&&`.
#[test]
fn test_find_or_chain_still_rewritten() {
    skim_cmd()
        .arg("rewrite")
        .write_stdin("find . || echo fail\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("skim find"));
}

// ============================================================================
// Task 6a: compress-or-skip negative tests (AD-RW-2)
// ============================================================================

/// `ls --help` must NOT be rewritten — informational invocations pass through.
#[test]
fn test_rewrite_ls_help_passthrough() {
    skim_cmd()
        .arg("rewrite")
        .write_stdin("ls --help\n")
        .assert()
        .failure(); // skip_if_flag_prefix fires
}

/// `wc --version` must NOT be rewritten.
#[test]
fn test_rewrite_wc_version_passthrough() {
    skim_cmd()
        .arg("rewrite")
        .write_stdin("wc --version\n")
        .assert()
        .failure(); // skip_if_flag_prefix fires
}

/// `ls | head` — catch-all ls rule is excluded on pipe source (AD-RW-2).
#[test]
fn test_rewrite_ls_pipe_excluded() {
    skim_cmd()
        .arg("rewrite")
        .write_stdin("ls | head\n")
        .assert()
        .failure(); // pipe-source excluded
}

/// Bare `ls` (renamed from test_rewrite_ls_no_match) — catch-all matches and rewrites.
#[test]
fn test_rewrite_ls_catch_all_matches() {
    // NOTE: bare `ls` matches the catch-all rule (B.1) added in v2.5.1 and
    // IS rewritten to `skim ls` when NOT on the source side of a pipe (v2.8.0 flat dispatch).
    skim_cmd()
        .args(["rewrite", "ls"])
        .assert()
        .success()
        .stdout(predicate::str::contains("skim ls"));
}

// ============================================================================
// D5 parity fix — head/tail full-mode and signed-count bail (RED at 167e73f)
// ============================================================================

/// Execute a rewritten skim command string and return stdout as a String.
///
/// Parses `SKIM_REWRITTEN_FROM=<tool> skim <args...>` and runs the cargo-built
/// skim binary (never a bare `skim` on PATH).  The cache is redirected to the
/// supplied `cache_dir` to avoid stale parser-cache interference.
fn execute_rewrite(rewrite_str: &str, cache_dir: &std::path::Path) -> String {
    let trimmed = rewrite_str.trim();
    let mut words = trimmed.split_ascii_whitespace();
    let env_pair = words
        .next()
        .expect("rewrite string must start with ENV=VAL");
    let _skim_word = words.next().expect("rewrite string must contain 'skim'");
    let args: Vec<&str> = words.collect();
    let (env_key, env_val) = env_pair.split_once('=').expect("env pair must contain '='");

    let out = std::process::Command::new(common::skim_bin())
        .env("SKIM_DISABLE_ANALYTICS", "1")
        .env("NO_COLOR", "1")
        .env("SKIM_CACHE_DIR", cache_dir)
        .env(env_key, env_val)
        .env_remove("SKIM_PASSTHROUGH")
        .args(&args)
        .output()
        .expect("skim binary must run");

    String::from_utf8(out.stdout).expect("skim stdout must be UTF-8")
}

/// Tail fixture: 11-line Rust function with semicolon-terminated `let` bindings.
///
/// With `--mode=pseudo` the semicolons are stripped; with `--mode=full` the file
/// is verbatim.  Lines 8–11 (the last 4 lines) contain `let g` and `let h` with
/// trailing `;`, making the pseudo and full outputs byte-distinguishable.
const TAIL_FIXTURE_RS: &str = "\
fn compute(n: i32) -> i32 {\n\
    let a = n * 2;\n\
    let b = a + 1;\n\
    let c = b - 3;\n\
    let d = c * c;\n\
    let e = d / 2;\n\
    let f = e + 10;\n\
    let g = f - 7;\n\
    let h = g % 5;\n\
    h\n\
}\n\
";

/// Head fixture: 40-line Rust file (8 four-line functions separated by blank
/// lines).  The first 19 lines are the content block produced by
/// `--max-lines 20`; each function body has a semicolon-terminated `let`
/// binding that pseudo mode strips, making the pseudo and full outputs
/// byte-distinguishable.  No multi-line strings or fences (ADR-016 safe cut).
const HEAD_FIXTURE_RS: &str = "\
fn f01(x: i32) -> i32 {\n\
    let a = x + 1;\n\
    a\n\
}\n\
\n\
fn f02(x: i32) -> i32 {\n\
    let b = x + 2;\n\
    b\n\
}\n\
\n\
fn f03(x: i32) -> i32 {\n\
    let c = x + 3;\n\
    c\n\
}\n\
\n\
fn f04(x: i32) -> i32 {\n\
    let d = x + 4;\n\
    d\n\
}\n\
\n\
fn f05(x: i32) -> i32 {\n\
    let e = x + 5;\n\
    e\n\
}\n\
\n\
fn f06(x: i32) -> i32 {\n\
    let f = x + 6;\n\
    f\n\
}\n\
\n\
fn f07(x: i32) -> i32 {\n\
    let g = x + 7;\n\
    g\n\
}\n\
\n\
fn f08(x: i32) -> i32 {\n\
    let h = x + 8;\n\
    h\n\
}\n\
";

/// RED at 167e73f: `tail -5 <file>` currently rewrites to `--mode=pseudo`.
///
/// The rewritten command produces a content block (stdout minus the leading
/// elision-marker line) that today does NOT match `/usr/bin/tail -4 <file>`
/// because pseudo strips trailing `;` from Rust `let` bindings.
///
/// Today observed rewrite: `SKIM_REWRITTEN_FROM=tail skim <file> --mode=pseudo --last-lines 5`
/// After fix:               `SKIM_REWRITTEN_FROM=tail skim <file> --mode=full  --last-lines 5`
///
/// With `--mode=full --last-lines 5` the output is 5 lines total (1 leading
/// elision marker + 4 content lines verbatim), so the content block equals
/// `/usr/bin/tail -4 <file>` byte-for-byte.
#[test]
fn test_rewrite_tail_full_mode_content_byte_identical_to_raw_tail() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("compute.rs");
    fs::write(&file, TAIL_FIXTURE_RS).unwrap();
    let file_str = file.to_str().unwrap();

    // Obtain the rewritten command string.
    let rewrite_out = skim_cmd()
        .args(["rewrite", "tail", "-5", file_str])
        .output()
        .unwrap();
    assert!(
        rewrite_out.status.success(),
        "skim rewrite tail -5 must succeed"
    );
    let rewrite_str = String::from_utf8(rewrite_out.stdout).unwrap();

    // Execute the rewritten command via the cargo-built binary.
    let cache_dir = dir.path().join("cache");
    let skim_stdout = execute_rewrite(&rewrite_str, &cache_dir);

    // Content block: drop the first (leading elision-marker) line.
    let lines: Vec<&str> = skim_stdout.lines().collect();
    assert!(
        lines.len() >= 2,
        "skim output must have at least 2 lines (marker + content); rewrite was: {rewrite_str}"
    );
    let content_block = lines[1..].join("\n") + "\n";

    // Expected: the last 4 raw lines from the control binary.
    let raw_out = std::process::Command::new("/usr/bin/tail")
        .args(["-4", file_str])
        .output()
        .unwrap();
    let expected = String::from_utf8(raw_out.stdout).unwrap();

    assert_eq!(
        content_block, expected,
        "content block must be byte-identical to /usr/bin/tail -4 output\n\
         rewrite was: {rewrite_str}\n\
         content block: {content_block:?}\n\
         expected:      {expected:?}"
    );
}

/// RED at 167e73f: `head -20 <file>` currently rewrites to `--mode=pseudo`.
///
/// The rewritten command produces a content block (stdout minus the trailing
/// elision-marker line) that today does NOT match `/usr/bin/head -19 <file>`
/// because pseudo strips trailing `;` from Rust `let` bindings.
///
/// Today observed rewrite: `SKIM_REWRITTEN_FROM=head skim <file> --mode=pseudo --max-lines 20`
/// After fix:               `SKIM_REWRITTEN_FROM=head skim <file> --mode=full  --max-lines 20`
///
/// With `--mode=full --max-lines 20` the output is 20 lines total (19 content
/// lines verbatim + 1 trailing elision marker), so the content block equals
/// `/usr/bin/head -19 <file>` byte-for-byte.
#[test]
fn test_rewrite_head_full_mode_content_byte_identical_to_raw_head() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("funcs.rs");
    fs::write(&file, HEAD_FIXTURE_RS).unwrap();
    let file_str = file.to_str().unwrap();

    // Obtain the rewritten command string.
    let rewrite_out = skim_cmd()
        .args(["rewrite", "head", "-20", file_str])
        .output()
        .unwrap();
    assert!(
        rewrite_out.status.success(),
        "skim rewrite head -20 must succeed"
    );
    let rewrite_str = String::from_utf8(rewrite_out.stdout).unwrap();

    // Execute the rewritten command via the cargo-built binary.
    let cache_dir = dir.path().join("cache");
    let skim_stdout = execute_rewrite(&rewrite_str, &cache_dir);

    // Content block: drop the last (trailing elision-marker) line.
    let lines: Vec<&str> = skim_stdout.lines().collect();
    assert!(
        lines.len() >= 2,
        "skim output must have at least 2 lines (content + marker); rewrite was: {rewrite_str}"
    );
    let content_block = lines[..lines.len() - 1].join("\n") + "\n";

    // Expected: the first 19 raw lines from the control binary.
    let raw_out = std::process::Command::new("/usr/bin/head")
        .args(["-19", file_str])
        .output()
        .unwrap();
    let expected = String::from_utf8(raw_out.stdout).unwrap();

    assert_eq!(
        content_block, expected,
        "content block must be byte-identical to /usr/bin/head -19 output\n\
         rewrite was: {rewrite_str}\n\
         content block: {content_block:?}\n\
         expected:      {expected:?}"
    );
}

/// RED at 167e73f: `skim rewrite "tail -n +5 <file>"` exits 0 and prints a rewrite.
///
/// Today observed: `SKIM_REWRITTEN_FROM=tail skim <file> --mode=pseudo --last-lines 5`
/// (meaning "+5" is silently parsed as 5, inverting the POSIX from-line semantics).
///
/// After fix: exits non-zero with empty stdout (bail), mirroring how
/// `tail -f` and `head -c 100` already bail.
#[test]
fn test_rewrite_tail_signed_plus_count_exits_nonzero() {
    // A real file is not required — is_code_file only checks the extension.
    skim_cmd()
        .args(["rewrite", "tail", "-n", "+5", "example.rs"])
        .assert()
        .failure()
        .stdout(predicate::str::is_empty());
}

/// RED at 167e73f: bare `skim rewrite "head <file>"` exits 0 but the output
/// contains NO `--max-lines` bound, leaving the entire file exposed.
///
/// Today observed: `SKIM_REWRITTEN_FROM=head skim <file> --mode=pseudo`
/// After fix: output contains `--max-lines 10` (POSIX default).
#[test]
fn test_rewrite_head_bare_no_count_contains_default_max_lines_10() {
    skim_cmd()
        .args(["rewrite", "head", "example.rs"])
        .assert()
        .success()
        .stdout(predicate::str::contains("--max-lines 10"));
}

// ============================================================================
// Rot guard for the PATH-hermetic rewrite harness (#317 Step 2b / PF-038)
// ============================================================================

/// `common::REWRITE_*_PROGRAMS` must name exactly the programs the engine can
/// rewrite — no more, no less.
///
/// # Why a guard test rather than a derived list
///
/// `rskim` is bin-only (no `src/lib.rs`), so an integration test binary cannot
/// `use` the rule table as data; the harness's list is a literal, and a literal
/// silently rots the day a rule is added.  This test is where that rot becomes
/// loud: it re-derives both lists from the engine source that defines them and
/// fails naming the difference.  Keeping the derivation HERE rather than inside
/// `common::` also keeps the two `include_str!` bodies out of the ~90 test
/// binaries that compile `common` but never rewrite anything.
///
/// # Why it cannot pass vacuously
///
/// A scan that stops matching returns an EMPTY set, which no longer equals a
/// 64-entry literal — so a format change in `rules.rs` fails this test instead
/// of quietly shrinking the stub set back toward host dependence (PF-025).  The
/// `unparsed` arm catches the narrower case where a `prefix:` field is still
/// recognisable but its first token is not on the same line.
#[test]
fn test_rewrite_target_program_lists_match_the_engine() {
    const RULES_SRC: &str = include_str!("../src/cmd/rewrite/rules.rs");
    const ENGINE_SRC: &str = include_str!("../src/cmd/rewrite/engine.rs");

    // --- Rule table: one program per `prefix:` field head. -----------------
    let mut scanned_rules: Vec<&str> = Vec::new();
    let mut unparsed: Vec<&str> = Vec::new();
    for line in RULES_SRC.lines() {
        let Some(rest) = line.trim_start().strip_prefix("prefix: &[") else {
            continue;
        };
        // `prefix: &[&'a str],` is the field TYPE in a function signature, not
        // a rule value.  A leading `&` is what tells the two apart.
        if rest.starts_with('&') {
            continue;
        }
        match rest.strip_prefix('"').and_then(|r| r.split('"').next()) {
            Some(program) if !program.is_empty() => scanned_rules.push(program),
            _ => unparsed.push(line.trim()),
        }
    }
    assert!(
        unparsed.is_empty(),
        "a `prefix:` field in rules.rs no longer carries its first token on the \
         same line, so this scan cannot read it and the harness stub set would \
         silently shrink. Teach the scan the new shape. Offending lines: \
         {unparsed:?}"
    );

    // --- Custom handlers: the rows of `CUSTOM_HANDLERS`. --------------------
    let scanned_handlers: Vec<&str> = ENGINE_SRC
        .lines()
        .filter_map(|line| {
            let t = line.trim_start();
            let rest = t.strip_prefix("(\"")?;
            let (program, tail) = rest.split_once('"')?;
            tail.trim_start()
                .starts_with(", try_rewrite_")
                .then_some(program)
        })
        .collect();

    // --- Compare, as sorted deduplicated sets. -----------------------------
    // A nested `fn` rather than a closure: a closure cannot express that the
    // borrow in the returned `Vec` is the SAME one it took in, so inference
    // gives the argument and the return distinct lifetimes and rejects it.
    fn sorted(mut v: Vec<&str>) -> Vec<&str> {
        v.sort_unstable();
        v.dedup();
        v
    }
    assert_eq!(
        sorted(scanned_rules),
        sorted(common::REWRITE_RULE_TABLE_PROGRAMS.to_vec()),
        "common::REWRITE_RULE_TABLE_PROGRAMS no longer matches the `prefix:` \
         heads in cmd/rewrite/rules.rs (left = the table, right = the list). A \
         program only in the table is one whose rewrite tests are host-\
         dependent under Step 2b (#317, PF-038) until it is added; a program \
         only in the list is dead weight. Update the list in \
         tests/common/mod.rs."
    );
    assert_eq!(
        sorted(scanned_handlers),
        sorted(common::REWRITE_CUSTOM_HANDLER_PROGRAMS.to_vec()),
        "common::REWRITE_CUSTOM_HANDLER_PROGRAMS no longer matches the \
         `CUSTOM_HANDLERS` rows in cmd/rewrite/engine.rs (left = the rows, \
         right = the list). Step 2b gates these exactly like a table \
         rule, so a new handler needs an entry. Update the list in \
         tests/common/mod.rs."
    );
}

/// The harness `PATH` delivers its one guarantee: every rewritable program
/// resolves for a spawned skim.
///
/// This is the property all four rewrite test files depend on, asserted once
/// and directly rather than inferred from 61 downstream verdicts.  Without it,
/// a helper that silently produced no stubs at all (an empty `TempDir`, a
/// `PATH` that failed to prepend) would leave every one of those verdicts
/// host-dependent while this file stayed green on a well-stocked machine.
///
/// `./gradlew` and `./mvnw` are excluded by construction: `resolves_in` treats a
/// `/`-bearing program as an explicit path stat'd against the child's cwd and
/// never searches `PATH`, so no directory on `PATH` can serve them.  That is a
/// real gap in the harness, and it is asserted as such below rather than left
/// for a reader to discover — a test that rewrites `./gradlew build` needs a
/// stub in a `.current_dir()` of its own.
#[cfg(unix)]
#[test]
fn test_rewrite_stub_path_makes_every_rewritable_program_resolvable() {
    use std::os::unix::fs::PermissionsExt;

    let dirs: Vec<std::path::PathBuf> =
        std::env::split_paths(common::rewrite_stub_path()).collect();
    assert!(
        dirs.len() > 1,
        "the harness PATH must PREPEND to the inherited one, not replace it — \
         the tests still need git, sh and the real toolchain"
    );

    let resolves = |program: &str| {
        dirs.iter().any(|dir| {
            std::fs::metadata(dir.join(program))
                .map(|m| m.is_file() && (m.permissions().mode() & 0o111) != 0)
                .unwrap_or(false)
        })
    };

    let (explicit, searchable): (Vec<&&str>, Vec<&&str>) = common::REWRITE_RULE_TABLE_PROGRAMS
        .iter()
        .chain(common::REWRITE_CUSTOM_HANDLER_PROGRAMS)
        .partition(|p| p.contains('/'));

    let unresolvable: Vec<&&str> = searchable
        .iter()
        .copied()
        .filter(|p| !resolves(p))
        .collect();
    assert!(
        unresolvable.is_empty(),
        "these rewritable programs resolve nowhere on the harness PATH, so \
         Step 2b will decline to rewrite them and every assertion about them \
         is host-dependent: {unresolvable:?}"
    );

    assert_eq!(
        explicit,
        vec![&"./gradlew", &"./mvnw"],
        "the set of rewritable programs a PATH cannot serve has changed. Each \
         new `/`-bearing entry is a hole in this harness, not a passing case."
    );
}

// ============================================================================
// Production resolvability probe (#317 Step 2b / PF-038)
// ============================================================================
//
// The unit tests in `cmd/rewrite/engine.rs` replace the probe with a test
// override, and every other test in this file runs under `rewrite_stub_path()`,
// where each rewritable program resolves.  So nothing above reaches the probe
// the shipped binary uses.  These tests do: each runs the real binary with a
// private `PATH`, and each pair holds the command fixed so that only whether
// `wc` resolves changes between the two halves.

/// A sandboxed skim whose `PATH` is exactly `path_dir`.
///
/// `skim_sandboxed` redirects `HOME` and `SKIM_CACHE_DIR` into `home`, which is
/// what keeps hook mode's force-raw sidecar and `hook.log` away from the real
/// cache (PF-017).  `PATH` is then replaced rather than prepended to, so the
/// host's own `wc` (or any other tool) cannot make the program resolve.
#[cfg(unix)]
fn skim_with_private_path(
    home: &std::path::Path,
    path_dir: &std::path::Path,
) -> assert_cmd::Command {
    let mut cmd = common::skim_sandboxed(home);
    cmd.env("PATH", path_dir);
    cmd
}

/// A Claude Code PreToolUse payload for `command`.
#[cfg(unix)]
fn hook_payload(command: &str) -> String {
    common::claude_hook_input(command).to_string()
}

/// `skim rewrite wc -l file` declines when no `wc` is on `PATH`.
#[cfg(unix)]
#[test]
fn test_rewrite_declines_a_program_that_resolves_nowhere() {
    let home = TempDir::new().unwrap();
    let empty_path = TempDir::new().unwrap();

    skim_with_private_path(home.path(), empty_path.path())
        .args(["rewrite", "wc", "-l", "file"])
        .assert()
        .code(1)
        .stdout(predicate::str::is_empty());
}

/// The same tokens rewrite once a `wc` executable is on `PATH`.
#[cfg(unix)]
#[test]
fn test_rewrite_rewrites_the_same_program_once_it_resolves() {
    let home = TempDir::new().unwrap();
    let path_dir = TempDir::new().unwrap();
    common::make_stub(path_dir.path(), "wc", "", "", 0);

    let output = skim_with_private_path(home.path(), path_dir.path())
        .args(["rewrite", "wc", "-l", "file"])
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();

    assert_eq!(
        String::from_utf8(output).unwrap().trim_end(),
        "skim wc -l file"
    );
}

/// Hook mode writes no response for `wc …` when no `wc` is on `PATH`, so the
/// agent's original command runs untouched.
#[cfg(unix)]
#[test]
fn test_hook_declines_a_program_that_resolves_nowhere() {
    let home = TempDir::new().unwrap();
    let empty_path = TempDir::new().unwrap();

    skim_with_private_path(home.path(), empty_path.path())
        .args(["rewrite", "--hook"])
        .write_stdin(hook_payload("wc -l file"))
        .assert()
        .success()
        .stdout(predicate::str::is_empty());
}

/// Hook mode answers the same command with a rewrite once `wc` resolves.
#[cfg(unix)]
#[test]
fn test_hook_rewrites_the_same_program_once_it_resolves() {
    let home = TempDir::new().unwrap();
    let path_dir = TempDir::new().unwrap();
    common::make_stub(path_dir.path(), "wc", "", "", 0);

    skim_with_private_path(home.path(), path_dir.path())
        .args(["rewrite", "--hook"])
        .write_stdin(hook_payload("wc -l file"))
        .assert()
        .success()
        .stdout(predicate::str::contains("skim wc -l file"));
}
