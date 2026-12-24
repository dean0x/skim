//! PF-024 for `gh`: when the ADR-001 guard elects raw, the body must be the
//! output of the command the **user** typed — not of the one skim synthesised.
//!
//! # The defect
//!
//! Every `gh` view/list handler injects `--json <fields>` in `prepare_args` so
//! the response is parseable.  When the net-savings guard then decides the
//! structured summary is not smaller than the input, it emits "raw" — and the
//! raw it had was the injected command's JSON.  The reader asked for
//! `gh issue view 93` and got a wire-format JSON object instead, usually larger
//! than what they would have seen without skim in the path at all.
//!
//! # The fix under test
//!
//! `run_tool_rerunnable` hands `execution::RawFallback` the user's argv,
//! captured before `prepare_args` touches it.  `RawFallback` holds the command
//! **unexecuted**; it is resolved at exactly one place — the guard's
//! `Passthrough` arm.  So the second `gh` invocation happens only when the
//! guard has already thrown the compressed view away, never on the common path.
//! `gh api` is excluded outright: it issues whatever HTTP method its caller
//! asked for, and re-running a non-idempotent command to improve a display is
//! not a trade worth making.
//!
//! # Fixtures
//!
//! The two JSON payloads are the ones `cli_e2e_rewrite.rs` already uses and
//! documents, reused for their already-measured guard verdicts (minimal: 114 B,
//! guard serves raw — pinned by
//! `test_gh_minimal_payload_guard_serves_raw_on_both_gate_branches`; populated:
//! 381 B → 352 B summary, guard keeps).  PF-027: they are reused at their
//! measured sizes and must not be resized to move a verdict.

#![cfg(unix)]

mod common;

/// Minimal issue-view payload — nothing for the compressor to find, so the
/// ADR-001 guard elects raw.  This is the branch the fix is about.
const MINIMAL_JSON: &str = r#"{"number":93,"state":"OPEN","title":"Test","body":"__FAKE_GH_SENTINEL__","labels":[],"assignees":[],"comments":[]}"#;

/// Populated payload — the summary is genuinely smaller, so the guard keeps the
/// compressed view and no fallback is owed.
const POPULATED_JSON: &str = r#"{"number":93,"state":"OPEN","title":"Test PR: add feature","body":"__FAKE_GH_SENTINEL__ Feature: structured output. Tasks: API design, tests, implementation, review. Acceptance: all tests pass, no regressions.","labels":[{"name":"enhancement"},{"name":"needs-review"}],"assignees":[{"login":"octocat"}],"comments":[{"author":{"login":"reviewer"},"body":"LGTM, just fix the nits"}]}"#;

/// What the user's own `gh issue view 93` prints — the bytes the fallback owes
/// them.  Deliberately shares no vocabulary with the JSON payloads so an
/// assertion on it cannot be satisfied by the injected output (ADR-003's
/// "assert on content the broken render could not produce").
const USER_VIEW_TEXT: &str = "Test #93 OPEN opened by octocat";

/// Install a `gh` stub that answers differently depending on whether skim's
/// injected `--json` is present, and appends one byte per invocation to
/// `$GH_CALL_LOG` so the number of runs is observable.
fn install_gh_stub(dir: &std::path::Path, json_payload: &str) {
    install_gh_stub_with(dir, json_payload, ("", ""), 0);
}

/// [`install_gh_stub`] with the stderr of the `--json` run and of the user's own
/// run, and the exit code of the user's own run.
fn install_gh_stub_with(
    dir: &std::path::Path,
    json_payload: &str,
    (json_err, user_err): (&str, &str),
    user_code: i32,
) {
    let script = String::new()
        + "#!/bin/sh\n"
        + "printf 'x' >> \"$GH_CALL_LOG\"\n"
        + "for a in \"$@\"; do\n"
        + "  if [ \"$a\" = \"--json\" ]; then\n"
        + "    printf '%s' '"
        + json_payload
        + "'\n"
        + &format!("    printf '%s' '{json_err}' >&2\n")
        + "    exit 0\n"
        + "  fi\n"
        + "done\n"
        + "printf '%s\\n' '"
        + USER_VIEW_TEXT
        + "'\n"
        + &format!("printf '%s' '{user_err}' >&2\nexit {user_code}\n");
    common::write_stub_script(dir, "gh", &script);
}

/// Number of times the stub was invoked.
fn call_count(log: &std::path::Path) -> usize {
    std::fs::read(log).map(|b| b.len()).unwrap_or(0)
}

/// Run `skim gh <args>` against the stub, returning stdout and the call count.
fn run_skim_gh(dir: &std::path::Path, args: &[&str]) -> (String, usize) {
    let log = dir.join("calls.log");
    let mut cmd = common::skim();
    // The escape hatch would bypass the guard entirely and make every
    // assertion below vacuous (PF-026).
    cmd.env_remove("SKIM_PASSTHROUGH");
    cmd.env_remove("SKIM_DEBUG");
    let out = cmd
        .env("PATH", common::stub_path(dir))
        .env("GH_CALL_LOG", &log)
        .args(args)
        .output()
        .expect("skim gh must run");
    (
        String::from_utf8_lossy(&out.stdout).into_owned(),
        call_count(&log),
    )
}

// ============================================================================
// The fallback body
// ============================================================================

/// The defect, stated as an observable: on the guard's raw branch stdout must
/// carry what `gh issue view 93` prints, and must NOT carry the `--json`
/// response skim asked for on the reader's behalf.
#[test]
fn guard_fallback_serves_the_users_command_not_the_injected_one() {
    let dir = tempfile::tempdir().expect("tempdir");
    install_gh_stub(dir.path(), MINIMAL_JSON);

    let (stdout, calls) = run_skim_gh(dir.path(), &["gh", "issue", "view", "93"]);

    assert!(
        stdout.contains(USER_VIEW_TEXT),
        "the guard's raw branch must emit the user's own command output; \
         got:\n{stdout}"
    );
    assert!(
        !stdout.contains("\"number\":93"),
        "the injected `--json` response must never be served as the fallback \
         body — the reader did not ask for wire format (PF-024); got:\n{stdout}"
    );
    assert!(
        !stdout.contains("issue view"),
        "no skim-structured summary may appear when the guard chose raw; \
         got:\n{stdout}"
    );
    assert_eq!(
        calls, 2,
        "the injected run plus exactly one re-run of the user's argv"
    );
}

/// The same obligation on the catch-all route, which is where
/// `route_rerunnable` actually decides anything at run time: `gh pr list` is
/// one of the three shapes `list::prepare_args` injects into.
#[test]
fn catch_all_list_route_serves_the_users_command() {
    let dir = tempfile::tempdir().expect("tempdir");
    install_gh_stub(dir.path(), MINIMAL_JSON);

    let (stdout, calls) = run_skim_gh(dir.path(), &["gh", "pr", "list"]);

    assert!(
        stdout.contains(USER_VIEW_TEXT),
        "`gh pr list` injects `--json number,title,state,author`, so its \
         fallback owes the user their own output; got:\n{stdout}"
    );
    assert!(
        !stdout.contains("\"number\":93"),
        "the injected list JSON must not be served as the fallback body; \
         got:\n{stdout}"
    );
    assert_eq!(
        calls, 2,
        "the injected run plus one re-run of the user's argv"
    );
}

/// The body, the stderr and the exit code are those of one run: the user's own
/// command. `gh` exits 8 for checks that fail or are pending.
#[test]
fn the_stderr_of_a_failed_second_run_shows_once_as_written() {
    let dir = tempfile::tempdir().expect("tempdir");
    let user_err = "\u{1b}[31mX\u{1b}[0m 1 check failed\n  see the log\n";
    let errors = ("a note about the json fields\n", user_err);
    install_gh_stub_with(dir.path(), MINIMAL_JSON, errors, 8);

    let mut cmd = common::skim_sandboxed_std(dir.path(), &common::skim_bin());
    cmd.args(["gh", "issue", "view", "93"])
        .env("PATH", common::stub_path(dir.path()))
        .env("GH_CALL_LOG", dir.path().join("calls.log"));
    let run = common::run_bounded(cmd);

    assert_eq!(run.status.code(), Some(8));
    assert_eq!(
        String::from_utf8_lossy(&run.stdout),
        format!("{USER_VIEW_TEXT}\n")
    );
    assert_eq!(String::from_utf8_lossy(&run.stderr), user_err);
}

/// Run `skim gh issue view 93` over a `gh` that answers the `--json` run with
/// [`MINIMAL_JSON`] and a note, and then does `after_json`. Without `--json` it does
/// `typed`. Both are shell lines. Gives stdout, stderr and the exit code of skim.
fn view_with_second_run(after_json: &str, typed: &str) -> (String, String, Option<i32>) {
    let dir = tempfile::tempdir().expect("tempdir");
    let script = format!(
        "#!/bin/sh\nfor a in \"$@\"; do if [ \"$a\" = --json ]; then\n\
         printf '%s' '{MINIMAL_JSON}'\nprintf 'a note of the first run\\n' >&2\n\
         {after_json}\nexit 0\nfi; done\n{typed}\n"
    );
    common::write_stub_script(dir.path(), "gh", &script);
    let mut cmd = common::skim_sandboxed_std(dir.path(), &common::skim_bin());
    // No other `gh` is on this PATH, so a stub that is gone cannot start.
    cmd.args(["gh", "issue", "view", "93"])
        .env("PATH", dir.path());
    let run = common::run_bounded(cmd);
    (
        String::from_utf8(run.stdout).unwrap(),
        String::from_utf8(run.stderr).unwrap(),
        run.status.code(),
    )
}

/// The second run is the command that the reader typed, so it is the whole answer: both
/// streams and the exit code. A failure never shows the JSON of the first run with exit
/// code 0.
#[test]
fn the_second_run_is_the_answer_also_when_it_fails() {
    let killed = "[skim] gh killed by signal; output may be partial\n";
    for (typed, stdout, stderr, code) in [
        ("printf 'HTTP 404\\n' >&2; exit 1", "", "HTTP 404\n", 1),
        (
            "printf 'part\\n'; printf 'log in\\n' >&2; exit 4",
            "part\n",
            "log in\n",
            4,
        ),
        ("exit 1", "", "", 1),
        ("printf 'part\\n'; kill -9 $$", "part\n", killed, 1),
        ("printf 'text\\n'; exit 8", "text\n", "", 8),
        (
            "printf 'text\\n'; printf 'a note\\n' >&2",
            "text\n",
            "a note\n",
            0,
        ),
        // No stream gets a line end that gh did not print.
        (
            "printf 'text'; printf 'a note' >&2; exit 4",
            "text",
            "a note",
            4,
        ),
        ("exit 0", "", "", 0),
    ] {
        assert_eq!(
            view_with_second_run("", typed),
            (stdout.to_string(), stderr.to_string(), Some(code)),
            "{typed}"
        );
    }
}

/// Without a second run, the output of the first one is all there is, and one line says
/// that it is not the output of the typed command.
#[test]
fn a_second_run_that_cannot_start_leaves_the_first_output_and_a_line() {
    let (stdout, stderr, code) = view_with_second_run("/bin/rm \"$0\"", "exit 9");

    assert_eq!(stdout, MINIMAL_JSON);
    assert!(stderr.starts_with("[skim] gh: the second run"), "{stderr}");
    assert!(stderr.contains("could not start"), "{stderr}");
    assert_eq!(code, Some(0));
}

// ============================================================================
// Laziness
// ============================================================================

/// The re-run is the whole cost of this fix, and it must be paid only on the
/// branch that spends it.  A populated payload makes the guard keep the
/// compressed view, and then `gh` must be invoked exactly once.
///
/// This is what an eagerly-armed `raw_override` could not do: it needs the
/// user's bytes before the guard has an opinion, so it would double every
/// `gh` invocation — a second network round trip on the common path.
#[test]
fn no_second_run_when_the_guard_keeps_the_compressed_view() {
    let dir = tempfile::tempdir().expect("tempdir");
    install_gh_stub(dir.path(), POPULATED_JSON);

    let (stdout, calls) = run_skim_gh(dir.path(), &["gh", "issue", "view", "93"]);

    assert!(
        !stdout.contains(USER_VIEW_TEXT),
        "control: the guard must have KEPT the compressed view for this \
         payload, so the fallback text must be absent; got:\n{stdout}"
    );
    assert_eq!(
        calls, 1,
        "RawFallback must stay unresolved when the guard keeps the compressed \
         view — otherwise it is not lazy and every `gh` call pays twice"
    );
}

// ============================================================================
// gh api is excluded
// ============================================================================

/// `gh api` is a generic HTTP client: the same invocation shape can POST, PATCH
/// or DELETE.  It must be invoked exactly once whatever the guard decides.
#[test]
fn gh_api_is_never_re_run() {
    let dir = tempfile::tempdir().expect("tempdir");
    install_gh_stub(dir.path(), MINIMAL_JSON);

    let (_stdout, calls) = run_skim_gh(dir.path(), &["gh", "api", "repos/o/r/issues/93"]);

    assert_eq!(
        calls, 1,
        "`gh api` is not idempotent — it must never be re-run to improve a \
         display, regardless of the guard's verdict"
    );
}

/// `gh pr create` and friends reach the catch-all route.  Whatever the guard
/// decides there, the command must run once.
#[test]
fn mutating_catch_all_routes_are_never_re_run() {
    let dir = tempfile::tempdir().expect("tempdir");
    install_gh_stub(dir.path(), MINIMAL_JSON);

    let (_stdout, calls) = run_skim_gh(dir.path(), &["gh", "pr", "create", "--fill"]);

    assert_eq!(
        calls, 1,
        "`gh pr create` creates a pull request — a second run is not a display \
         improvement, it is a second pull request"
    );
}

// ============================================================================
// --exit-status
// ============================================================================

/// Run skim over a workflow run that failed, as `skim gh <args>` or as the PATH wrapper
/// `gh <args>`. The `gh` stub answers `--json` with the data of the run and exit code 0.
/// The typed command prints [`FAILED_RUN`] and [`FAILED_RUN_NOTE`] and fails.
///
/// Gives the run of skim, and the arguments of each start of `gh`.
fn run_of_a_failed_workflow(wrapper: bool, args: &[&str]) -> (std::process::Output, String) {
    use std::os::unix::process::CommandExt as _;

    let dir = tempfile::tempdir().expect("tempdir");
    let json = include_str!("fixtures/cmd/infra/gh_run_view.json");
    std::fs::write(dir.path().join("run.json"), json).unwrap();
    let script = format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{dir}/calls.log'\n\
         for a in \"$@\"; do if [ \"$a\" = --json ]; then cat '{dir}/run.json'; exit 0; fi; done\n\
         printf '%s' '{FAILED_RUN}'\nprintf '%s' '{FAILED_RUN_NOTE}' >&2\nexit 1\n",
        dir = dir.path().display(),
    );
    common::write_stub_script(dir.path(), "gh", &script);

    let mut cmd = common::skim_sandboxed_std(dir.path(), &common::skim_bin());
    if wrapper {
        cmd.arg0("gh");
    } else {
        cmd.arg("gh");
    }
    cmd.args(args).env("PATH", common::stub_path(dir.path()));
    let run = common::run_bounded(cmd);
    let calls = std::fs::read_to_string(dir.path().join("calls.log")).unwrap();
    (run, calls)
}

const FAILED_RUN: &str = "X main CI 451\n\nJOBS\nX test in 7s (ID 9)\n";
const FAILED_RUN_NOTE: &str = "a note of gh\n";

/// The exit code is the answer of this flag, so skim starts only the typed command.
#[test]
fn a_command_with_exit_status_runs_as_typed_and_keeps_its_exit_code() {
    for args in [
        &["run", "view", "451", "--exit-status"][..],
        &["run", "view", "--exit-status", "451"],
        &["run", "view", "451", "--exit-status=true"],
        &["run", "view", "--job", "9", "--exit-status"],
        &["run", "watch", "451", "--exit-status"],
        &["run", "watch", "--exit-status=true", "451"],
    ] {
        for wrapper in [false, true] {
            let (run, calls) = run_of_a_failed_workflow(wrapper, args);
            let name = format!("wrapper: {wrapper}, {args:?}");
            assert_eq!(run.status.code(), Some(1), "{name}");
            assert_eq!(String::from_utf8_lossy(&run.stdout), FAILED_RUN, "{name}");
            let stderr = String::from_utf8_lossy(&run.stderr);
            assert_eq!(stderr, FAILED_RUN_NOTE, "{name}");
            assert_eq!(calls, format!("{}\n", args.join(" ")), "{name}");
        }
    }
}

/// After `--` it is an argument, so the summary shows as without it.
#[test]
fn exit_status_after_the_separator_is_no_flag() {
    for wrapper in [false, true] {
        let args = ["run", "view", "451", "--", "--exit-status"];
        let (run, calls) = run_of_a_failed_workflow(wrapper, &args);
        let stdout = String::from_utf8_lossy(&run.stdout);
        assert!(stdout.contains("gh run view"), "{wrapper}: {stdout}");
        assert!(calls.contains("--json"), "{wrapper}: {calls}");
    }
}
