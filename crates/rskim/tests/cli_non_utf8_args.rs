//! Integration tests for non-UTF-8 command-line arguments (#720).
//!
//! Any skim invocation with a non-UTF-8 argument must end with a usage error
//! (exit code 2), never a Rust panic (exit code 101). Commands that support
//! `--json` error objects (`skim search` and `skim graph`) must also emit the
//! single-line `{"error": ...}` object on stdout when `--json` precedes `--`.
//!
//! Unix-only: constructing arbitrary non-UTF-8 `OsStr` arguments requires
//! `std::os::unix::ffi::OsStrExt`.

#[cfg(unix)]
mod common;

#[cfg(unix)]
mod non_utf8_args {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::process::CommandExt as _;
    use std::process::Command;

    use serde_json::{Value, json};

    use crate::common;

    const BAD: &[u8] = b"arg\xffbad";
    const EXPECTED_MSG: &str = "argument is not valid UTF-8";

    fn run_raw(args: &[&[u8]]) -> (i32, String, String) {
        let mut cmd = common::skim();
        for &arg in args {
            cmd.arg(OsStr::from_bytes(arg));
        }
        let output = cmd.output().expect("spawn skim");
        (
            output.status.code().unwrap_or(-1),
            String::from_utf8(output.stdout).expect("stdout must be valid UTF-8"),
            String::from_utf8(output.stderr).expect("stderr must be valid UTF-8"),
        )
    }

    #[test]
    fn generic_commands_return_exit_2_without_panicking() {
        let cases: &[&[&[u8]]] = &[
            &[BAD],
            &[b"--", BAD],
            &[b"--commit", BAD],
            &[b"--json", BAD],
            &[b"git", b"status", BAD],
            &[b"git", b"status", b"--json", BAD],
            &[b"heatmap", BAD],
            &[b"stats", BAD],
            &[BAD, b"search", b"--json"],
            &[b"--mode", BAD, b"search", b"--json"],
            &[b"--", b"search", b"--json", BAD],
        ];

        for &args in cases {
            let (code, stdout, stderr) = run_raw(args);
            assert_eq!(code, 2, "expected exit 2 for {args:?}, stderr={stderr:?}");
            assert!(
                stdout.is_empty(),
                "expected empty stdout for {args:?}, got {stdout:?}"
            );
            assert_eq!(
                stderr,
                format!("skim: {EXPECTED_MSG}\n"),
                "unexpected stderr for {args:?}"
            );
            assert!(
                !stderr.contains("panicked"),
                "must not panic for {args:?}: {stderr:?}"
            );
        }
    }

    #[test]
    fn search_emits_usage_error_and_json_error_object_when_requested() {
        for args in [
            &[b"search".as_slice(), BAD][..],
            &[b"search", b"--", b"--json", BAD],
        ] {
            let (code, stdout, stderr) = run_raw(args);
            assert_eq!(code, 2, "expected exit 2 for {args:?}, stderr={stderr:?}");
            assert!(
                stdout.is_empty(),
                "expected empty stdout for {args:?}, got {stdout:?}"
            );
            assert_eq!(stderr, format!("skim search: {EXPECTED_MSG}\n"));
        }

        for args in [
            &[b"search".as_slice(), b"--json", BAD][..],
            &[b"search", BAD, b"--json"],
            &[b"search", b"--json", b"--", BAD],
            &[b"--debug", b"search", b"--json", BAD],
        ] {
            let (code, stdout, stderr) = run_raw(args);
            assert_eq!(code, 2, "expected exit 2 for {args:?}, stderr={stderr:?}");
            assert_eq!(stderr, format!("skim search: {EXPECTED_MSG}\n"));
            assert_eq!(
                stdout.lines().count(),
                1,
                "expected one JSON line: {stdout:?}"
            );
            let parsed: Value = serde_json::from_str(stdout.trim()).expect("valid JSON error");
            assert_eq!(parsed, json!({ "error": EXPECTED_MSG }));
        }
    }

    #[test]
    fn graph_emits_usage_error_and_json_error_object_when_requested() {
        for args in [
            &[b"graph".as_slice(), b"callers", BAD][..],
            &[b"graph", b"callers", b"--", b"--json", BAD],
        ] {
            let (code, stdout, stderr) = run_raw(args);
            assert_eq!(code, 2, "expected exit 2 for {args:?}, stderr={stderr:?}");
            assert!(
                stdout.is_empty(),
                "expected empty stdout for {args:?}, got {stdout:?}"
            );
            assert_eq!(stderr, format!("skim graph: {EXPECTED_MSG}\n"));
        }

        for args in [
            &[b"graph".as_slice(), b"callers", BAD, b"--json"][..],
            &[b"graph", b"--json", b"callers", BAD],
            &[b"graph", BAD, b"--json"],
            &[b"--debug", b"graph", b"--json", BAD],
        ] {
            let (code, stdout, stderr) = run_raw(args);
            assert_eq!(code, 2, "expected exit 2 for {args:?}, stderr={stderr:?}");
            assert_eq!(stderr, format!("skim graph: {EXPECTED_MSG}\n"));
            assert_eq!(
                stdout.lines().count(),
                1,
                "expected one JSON line: {stdout:?}"
            );
            let parsed: Value = serde_json::from_str(stdout.trim()).expect("valid JSON error");
            assert_eq!(parsed, json!({ "error": EXPECTED_MSG }));
        }
    }

    #[test]
    fn wrapper_surface_rejects_non_utf8_arg_with_exit_2() {
        let mut cmd = Command::new(common::skim_bin());
        cmd.arg0("git")
            .arg("status")
            .arg(OsStr::from_bytes(BAD))
            .env("SKIM_DISABLE_ANALYTICS", "1")
            .env("NO_COLOR", "1");
        let output = cmd.output().expect("spawn skim as git wrapper");
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert_eq!(
            String::from_utf8_lossy(&output.stderr),
            format!("skim: {EXPECTED_MSG}\n")
        );
    }

    #[test]
    fn non_utf8_parent_dir_in_argv0_does_not_fail_valid_args() {
        let mut cmd = Command::new(common::skim_bin());
        cmd.arg0(OsStr::from_bytes(b"/tmp/\xff/skim"))
            .arg("--version")
            .env("SKIM_DISABLE_ANALYTICS", "1")
            .env("NO_COLOR", "1");
        let output = cmd.output().expect("spawn skim with non-UTF-8 argv0 dir");
        assert_eq!(
            output.status.code(),
            Some(0),
            "stderr={}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).starts_with("skim "),
            "stdout={}",
            String::from_utf8_lossy(&output.stdout)
        );
    }
}
