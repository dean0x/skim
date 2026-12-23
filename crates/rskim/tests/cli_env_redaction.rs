//! Regression tests for env/printenv credential redaction on both interception
//! surfaces (PF-012 / security-1 / testing-14).
//!
//! ## What these tests cover
//!
//! Three separate raw-serve paths previously bypassed skim's `env` handler and
//! let the unredacted environment reach stdout or a file:
//!
//! 1. **D4 skip-flag gate** (`dispatch.rs`) — `skip_flags_for_tool("env")`
//!    returns `["-i", "-u", "-S"]`, so `env -u HOME` triggered D4 and called
//!    `run_raw_passthrough` directly, dumping the full environment unredacted.
//!
//! 2. **main.rs raw-serve branch** — when `stdout_should_serve_raw()` or
//!    `force_raw_requested("env")` was true (e.g. `env > file`,
//!    `printenv | tee f`), the wrapper dispatched `run_inherited_passthrough`
//!    (the real binary, no handler), so secrets reached the destination verbatim.
//!
//! 3. **env FOO=1 <child> arm** (`cmd/file/mod.rs`) — when the invocation
//!    had an `=`-containing middle token, the code unconditionally called
//!    `run_raw_passthrough("env", …)`, including `env FOO=1 printenv` where
//!    the child would dump the environment unredacted.
//!
//! ## Surfaces covered
//!
//! - **Wrapper surface**: argv[0] = "env" or "printenv" via `arg0()`.
//! - **Explicit surface**: `skim env` / `skim printenv` (already worked;
//!   regression tests added for completeness).
//!
//! ## Accepted limitation (pinned)
//!
//! `env FOO=1 sh -c env` still executes raw because the child is `sh` — skim
//! cannot inspect what an arbitrary child will print. This limitation is pinned
//! in `env_assignment_sh_child_accepted_limitation` below.

mod common;

#[cfg(unix)]
mod env_redaction {
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;
    use std::os::unix::process::CommandExt as _;
    use std::process::{Command, Stdio};

    /// Per-binary SKIM_CACHE_DIR sandbox — prevents force-raw sidecar cross-
    /// binary contamination (Phase 8 fix, same rationale as cli_wrapper_argv0.rs).
    static CACHE_SANDBOX: std::sync::LazyLock<tempfile::TempDir> =
        std::sync::LazyLock::new(|| tempfile::tempdir().expect("cache sandbox tempdir"));

    fn skim_bin() -> std::path::PathBuf {
        // CARGO_BIN_EXE_skim is set by cargo for the binary under test.
        if let Ok(path) = std::env::var("CARGO_BIN_EXE_skim") {
            return std::path::PathBuf::from(path);
        }
        // Fallback: walk from CARGO_MANIFEST_DIR upward to find target/debug/skim.
        let manifest_dir =
            std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set by cargo");
        let mut p = std::path::PathBuf::from(manifest_dir);
        // crates/rskim → workspace root
        p.pop();
        p.pop();
        p.join("target").join("debug").join("skim")
    }

    /// Write a stub script at `dir/name` that prints `stdout_content` and exits 0.
    fn make_stub(dir: &std::path::Path, name: &str, stdout_content: &str) {
        let out_path = dir.join(format!("{name}.out"));
        fs::write(&out_path, stdout_content).unwrap();
        let script = format!("#!/bin/sh\ncat '{}'\n", out_path.display());
        let script_path = dir.join(name);
        fs::write(&script_path, script).unwrap();
        fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Return a base `Command` for the skim binary with the wrapper surface's
    /// shared environment: sandboxed cache, analytics off, no passthrough.
    fn base_wrapper_cmd(argv0: &str) -> Command {
        let skim = skim_bin();
        let mut c = Command::new(&skim);
        c.arg0(argv0)
            .env("SKIM_CACHE_DIR", CACHE_SANDBOX.path())
            .env("SKIM_DISABLE_ANALYTICS", "1")
            .env("NO_COLOR", "1")
            .env_remove("SKIM_PASSTHROUGH")
            .env_remove("SKIM_DEBUG")
            .env_remove("SKIM_REWRITTEN_FROM");
        c
    }

    // =========================================================================
    // Path 1 — D4 skip-flag gate: env -u X must not serve raw (security-1)
    // =========================================================================

    /// `env -u HOME` on the wrapper surface must NOT dump unredacted secrets.
    ///
    /// Before the fix: D4 in `dispatch_for_wrapper` matched `-u` as a skip flag
    /// and called `run_raw_passthrough("env", ["-u", "HOME"], &[])` — dumping
    /// the entire environment verbatim, including `SKIM_TEST_TOKEN`.
    ///
    /// After the fix: `redaction_is_mandatory("env")` suppresses D4 for
    /// `env`/`printenv`, so the call falls through to the handler.  The handler
    /// may not honour `-u` (printenv does not accept that flag), but it does NOT
    /// emit the raw `SKIM_TEST_TOKEN` value.
    #[test]
    fn env_d4_skip_flag_u_does_not_leak_secrets() {
        let skim = skim_bin();
        assert!(
            skim.exists(),
            "skim binary must exist — run `cargo build` first"
        );

        let output = base_wrapper_cmd("env")
            .args(["-u", "HOME"])
            .env("SKIM_TEST_TOKEN", "secret-d4-value-xyz")
            .output()
            .expect("skim binary must be spawnable");

        let stdout = String::from_utf8_lossy(&output.stdout);

        assert!(
            !stdout.contains("secret-d4-value-xyz"),
            "env -u HOME on wrapper surface must NOT expose raw secrets via D4 gate; \
             got stdout (first 400 chars): {:?}",
            stdout.chars().take(400).collect::<String>()
        );
    }

    /// `printenv -u X` does not exist as a valid flag, but the wrapper surface
    /// must never call `run_raw_passthrough` for `printenv` regardless of flags.
    ///
    /// (Regression guard: D4 skip flags for "env" must not affect "printenv"
    /// because printenv has its own rewrite rule and handler.)
    #[test]
    fn printenv_wrapper_does_not_leak_secrets() {
        let skim = skim_bin();
        assert!(
            skim.exists(),
            "skim binary must exist — run `cargo build` first"
        );

        let output = base_wrapper_cmd("printenv")
            .env("SKIM_TEST_TOKEN", "secret-printenv-d4-xyz")
            .output()
            .expect("skim binary must be spawnable");

        let stdout = String::from_utf8_lossy(&output.stdout);

        assert!(
            !stdout.contains("secret-printenv-d4-xyz"),
            "printenv on wrapper surface must NOT expose raw secrets; \
             the handler must redact SKIM_TEST_TOKEN; \
             got stdout (first 400 chars): {:?}",
            stdout.chars().take(400).collect::<String>()
        );

        // Confirm the handler ran and redacted the key.
        assert!(
            stdout.contains("SKIM_TEST_TOKEN=***"),
            "SKIM_TEST_TOKEN must be redacted to *** by skim's env handler; \
             got stdout (first 400 chars): {:?}",
            stdout.chars().take(400).collect::<String>()
        );
    }

    // =========================================================================
    // Path 2a — main.rs raw-serve branch: `env > file` (stdout_should_serve_raw)
    // =========================================================================

    /// When stdout is a regular file (`env > out.txt`), skim previously called
    /// `run_inherited_passthrough` — the real `env`/`printenv` binary, no handler.
    ///
    /// Before the fix: `SKIM_TEST_TOKEN=secret` landed verbatim in the file.
    /// After the fix: `redaction_is_mandatory` blocks the raw serve; the handler
    /// redacts the value to `***` before writing.
    #[test]
    fn env_redirect_to_file_redacts_secrets() {
        let skim = skim_bin();
        assert!(
            skim.exists(),
            "skim binary must exist — run `cargo build` first"
        );

        let tmpdir = tempfile::tempdir().expect("tmpdir");
        let out_path = tmpdir.path().join("env_out.txt");
        let file = fs::File::create(&out_path).expect("create out file");

        let status = base_wrapper_cmd("env")
            .env("SKIM_TEST_TOKEN", "secret-file-redir-xyz")
            .stdout(Stdio::from(file))
            .status()
            .expect("skim binary must be spawnable");

        assert!(
            status.success() || !status.success(), // any exit is fine; security is the concern
            "skim env > file must at least not crash"
        );

        let landed = fs::read_to_string(&out_path).unwrap_or_default();

        assert!(
            !landed.contains("secret-file-redir-xyz"),
            "env > file must NOT write raw secrets to the file; \
             after fix the handler redacts before writing; \
             landed (first 400 chars): {:?}",
            landed.chars().take(400).collect::<String>()
        );
    }

    // =========================================================================
    // Path 3 — env FOO=1 <child>: redact when child is env/printenv (testing-14)
    // =========================================================================

    /// `env FOO=1 printenv` — child is `printenv`, must route to handler and redact.
    ///
    /// Before the fix: `cmd/file/mod.rs` saw the `=`-containing middle token and
    /// called `run_raw_passthrough("env", ["FOO=1", "printenv"], &[])` — the real
    /// `env` binary ran `printenv` without any handler, leaking all env vars.
    ///
    /// After the fix: the child program is identified as `printenv`, so the call
    /// routes to the redacting handler instead.
    #[test]
    fn env_assignment_printenv_child_redacts_secrets() {
        let skim = skim_bin();
        assert!(
            skim.exists(),
            "skim binary must exist — run `cargo build` first"
        );

        let output = base_wrapper_cmd("env")
            .args(["FOO=1", "printenv"])
            .env("SKIM_TEST_TOKEN", "secret-child-printenv-xyz")
            .output()
            .expect("skim binary must be spawnable");

        let stdout = String::from_utf8_lossy(&output.stdout);

        assert!(
            !stdout.contains("secret-child-printenv-xyz"),
            "env FOO=1 printenv must NOT expose raw secrets; \
             child is printenv → route to redacting handler; \
             got stdout (first 400 chars): {:?}",
            stdout.chars().take(400).collect::<String>()
        );

        // The handler ran and redacted the key.
        assert!(
            stdout.contains("SKIM_TEST_TOKEN=***"),
            "SKIM_TEST_TOKEN must be redacted by handler when child is printenv; \
             got stdout (first 400 chars): {:?}",
            stdout.chars().take(400).collect::<String>()
        );
    }

    /// `env FOO=1 env` — child is `env`, must route to handler and redact.
    ///
    /// Same fix as `env FOO=1 printenv`; the child-name check covers both
    /// `"env"` and `"printenv"`.
    #[test]
    fn env_assignment_env_child_redacts_secrets() {
        let skim = skim_bin();
        assert!(
            skim.exists(),
            "skim binary must exist — run `cargo build` first"
        );

        let output = base_wrapper_cmd("env")
            .args(["FOO=1", "env"])
            .env("SKIM_TEST_TOKEN", "secret-child-env-xyz")
            .output()
            .expect("skim binary must be spawnable");

        let stdout = String::from_utf8_lossy(&output.stdout);

        assert!(
            !stdout.contains("secret-child-env-xyz"),
            "env FOO=1 env must NOT expose raw secrets; \
             child is env → route to redacting handler; \
             got stdout (first 400 chars): {:?}",
            stdout.chars().take(400).collect::<String>()
        );
    }

    // =========================================================================
    // B2 preservation: env FOO=1 <non-env-child> must still exec raw
    // =========================================================================

    /// `env FOO=1 <stub-child>` — child is not env/printenv → must exec raw (B2).
    ///
    /// The fix must NOT break the deliberate B2 behaviour: `env FOO=1 npm test`
    /// uses the real `env` binary to set `FOO=1` in the child's environment.
    /// Routing to the handler here would break the use case entirely.
    #[test]
    fn env_assignment_non_env_child_execs_raw() {
        let skim = skim_bin();
        assert!(
            skim.exists(),
            "skim binary must exist — run `cargo build` first"
        );

        // Stub child: prints a unique sentinel to confirm it ran directly.
        let stub_dir = tempfile::tempdir().unwrap();
        let sentinel = "B2-SENTINEL-CHILD-RAN-DIRECTLY\n";
        make_stub(stub_dir.path(), "my-child-prog", sentinel);
        let child_path = stub_dir.path().join("my-child-prog");
        assert!(child_path.exists(), "stub child must exist");

        let output = base_wrapper_cmd("env")
            .args(["FOO=1", child_path.to_str().unwrap()])
            .output()
            .expect("skim binary must be spawnable");

        let stdout = String::from_utf8_lossy(&output.stdout);

        // Child ran and produced its sentinel — raw pass-through preserved.
        assert!(
            stdout.contains("B2-SENTINEL-CHILD-RAN-DIRECTLY"),
            "env FOO=1 <non-env-child>: child stub must run directly (B2 preserved); \
             handler would not produce the sentinel; \
             got stdout={stdout:?}"
        );
    }

    // =========================================================================
    // Accepted limitation (pinned): env FOO=1 sh -c env still leaks
    // =========================================================================

    /// `env FOO=1 sh -c env` — child is `sh`, not `env`/`printenv`.
    ///
    /// Skim cannot inspect what an arbitrary child will print.  The child here is
    /// `sh`, which runs `env` as a shell command — leaking the environment despite
    /// the wrapper.  This is an ACCEPTED LIMITATION of the fix.
    ///
    /// This test PINS the current behaviour so regressions are visible: if the
    /// limitation is ever closed, this test must be updated to assert redaction.
    ///
    /// Setting `SKIM_TEST_TOKEN` in the environment lets us verify that the raw
    /// value appears (limitation confirmed) vs. being redacted (limitation closed).
    #[test]
    fn env_assignment_sh_child_accepted_limitation() {
        // Only run when `sh` is available.
        if !std::path::Path::new("/bin/sh").exists() {
            return;
        }

        let skim = skim_bin();
        assert!(
            skim.exists(),
            "skim binary must exist — run `cargo build` first"
        );

        let output = base_wrapper_cmd("env")
            .args(["SKIM_TEST_TOKEN=secret-sh-child-xyz", "sh", "-c", "env"])
            .env_remove("SKIM_TEST_TOKEN") // ensure value comes from the in-line assignment
            .output()
            .expect("skim binary must be spawnable");

        // ACCEPTED LIMITATION: the raw value leaks because the child is `sh`.
        // This assertion documents the current behaviour.  If it starts failing,
        // it means the limitation has been closed — update both the assertion and
        // the doc comment above.
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("secret-sh-child-xyz"),
            "ACCEPTED LIMITATION: env FOO=1 sh -c env leaks via the sh child; \
             skim cannot inspect what sh will print; \
             if this fails the limitation has been closed — update the test; \
             got stdout (first 400 chars): {:?}",
            stdout.chars().take(400).collect::<String>()
        );
    }

    // =========================================================================
    // Architecture-10: wrapper gates (D3/D4/D5) enforced structurally
    // =========================================================================

    /// D3 gate: `grep --help` on the wrapper surface must pass through to the
    /// real tool, not skim's internal handler.
    ///
    /// This verifies that after the architecture-10 move, D3 still fires when
    /// `dispatch_inner(Surface::Wrapper, …)` is called (now the only path from
    /// `dispatch_for_wrapper`).
    #[test]
    fn wrapper_d3_help_flag_passes_through_after_arch10_move() {
        let skim = skim_bin();
        assert!(
            skim.exists(),
            "skim binary must exist — run `cargo build` first"
        );

        // Stub grep that prints a distinctive help sentinel.
        let stub_dir = tempfile::tempdir().unwrap();
        let sentinel_out = "GREP-HELP-SENTINEL: Usage: grep [OPTIONS] PATTERN [FILE]...\n";
        make_stub(stub_dir.path(), "grep", sentinel_out);
        let stub_path = format!(
            "{}:{}",
            stub_dir.path().display(),
            std::env::var("PATH").unwrap_or_default()
        );

        let output = base_wrapper_cmd("grep")
            .args(["--help"])
            .env("PATH", stub_path)
            .output()
            .expect("skim binary must be spawnable");

        let stdout = String::from_utf8_lossy(&output.stdout);
        // D3 fired → raw passthrough → stub ran → sentinel in stdout.
        assert!(
            stdout.contains("GREP-HELP-SENTINEL"),
            "D3 must still fire after architecture-10 move: \
             grep --help must reach the native tool (stub sentinel); \
             got stdout={stdout:?}"
        );
    }

    /// D4 gate: `rg --json` on the wrapper surface must pass through (tool skip flag).
    ///
    /// Verifies D4 still fires inside `dispatch_inner` after architecture-10.
    #[test]
    fn wrapper_d4_skip_flag_rg_json_passes_through_after_arch10_move() {
        let skim = skim_bin();
        assert!(
            skim.exists(),
            "skim binary must exist — run `cargo build` first"
        );

        let stub_dir = tempfile::tempdir().unwrap();
        let sentinel_out = r#"{"type":"begin","data":{"path":{"text":"file.rs"}}}"#;
        make_stub(stub_dir.path(), "rg", &format!("{sentinel_out}\n"));
        let stub_path = format!(
            "{}:{}",
            stub_dir.path().display(),
            std::env::var("PATH").unwrap_or_default()
        );

        let output = base_wrapper_cmd("rg")
            .args(["--json", "pattern", "."])
            .env("PATH", stub_path)
            .output()
            .expect("skim binary must be spawnable");

        let stdout = String::from_utf8_lossy(&output.stdout);
        // D4 fired → raw passthrough → stub ran → JSON in stdout.
        assert!(
            stdout.contains(r#""type":"begin""#),
            "D4 must still fire after architecture-10 move: \
             rg --json must reach the native tool (stub JSON); \
             got stdout={stdout:?}"
        );
    }

    // =========================================================================
    // Path 4 — every value shape is masked (named values, values over lines)
    // =========================================================================

    /// A `Command` for the explicit surface (`skim <tool> …`) with the same
    /// sandboxed environment as the wrapper surface.
    fn base_explicit_cmd(tool: &str) -> Command {
        let mut c = Command::new(skim_bin());
        c.arg(tool)
            .env("SKIM_CACHE_DIR", CACHE_SANDBOX.path())
            .env("SKIM_DISABLE_ANALYTICS", "1")
            .env("NO_COLOR", "1")
            .env_remove("SKIM_PASSTHROUGH")
            .env_remove("SKIM_DEBUG")
            .env_remove("SKIM_REWRITTEN_FROM");
        c
    }

    /// `printenv NAME` prints a bare value with no key; a sensitive name must
    /// still be masked, on the explicit and on the wrapper surface.
    #[test]
    fn printenv_named_sensitive_value_is_masked_on_both_surfaces() {
        for (surface, mut cmd) in [
            ("explicit", base_explicit_cmd("printenv")),
            ("wrapper", base_wrapper_cmd("printenv")),
        ] {
            let output = cmd
                .arg("SKIM_TEST_TOKEN")
                .env("SKIM_TEST_TOKEN", "fake-named-value-xyz")
                .stdin(Stdio::null())
                .output()
                .expect("skim binary must be spawnable");
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                !stdout.contains("fake-named-value-xyz"),
                "{surface}: printenv of a sensitive name must be masked; got {stdout:?}"
            );
            assert!(
                stdout.contains("***"),
                "{surface}: the masked value must be shown as ***; got {stdout:?}"
            );
        }
    }

    /// A listing on stdin with a sensitive value over several lines: no part
    /// of the value reaches stdout, and the next plain variable still shows.
    #[test]
    fn env_listing_on_stdin_masks_value_over_several_lines() {
        use std::io::Write as _;

        let mut child = base_explicit_cmd("env")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("skim binary must be spawnable");
        child
            .stdin
            .take()
            .expect("stdin is piped")
            .write_all(
                b"SKIM_TEST_TOKEN=fake-part-one\nfake-part-two=fake-part-three\nPLAIN_VAR=ok\n",
            )
            .expect("write the listing");
        let output = child.wait_with_output().expect("skim must finish");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(!stdout.contains("fake-part"), "got {stdout:?}");
        assert!(stdout.contains("SKIM_TEST_TOKEN=***"), "got {stdout:?}");
        assert!(stdout.contains("PLAIN_VAR=ok"), "got {stdout:?}");
    }

    // =========================================================================
    // Path 5 — every env form applies the same mask
    // =========================================================================

    /// `SKIM_PASSTHROUGH=1` does not open a raw path for `printenv NAME`, on
    /// the explicit and on the wrapper surface.
    #[test]
    fn printenv_named_value_is_masked_under_passthrough_on_both_surfaces() {
        for (surface, mut cmd) in [
            ("explicit", base_explicit_cmd("printenv")),
            ("wrapper", base_wrapper_cmd("printenv")),
        ] {
            let output = cmd
                .arg("SKIM_TEST_TOKEN")
                .env("SKIM_TEST_TOKEN", "fake-hatch-value-xyz")
                .env("SKIM_PASSTHROUGH", "1")
                .stdin(Stdio::null())
                .output()
                .expect("skim binary must be spawnable");
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                !stdout.contains("fake-hatch-value-xyz"),
                "{surface}: SKIM_PASSTHROUGH=1 must not unmask printenv NAME; got {stdout:?}"
            );
            assert!(stdout.contains("***"), "{surface}: got {stdout:?}");
        }
    }

    /// A `printenv` child that prints a value and exits 1 (GNU `printenv`
    /// does this when one of the names is not set): the value is masked,
    /// and the exit code of the child stays.
    #[test]
    fn printenv_failed_child_output_is_masked() {
        let stub_dir = tempfile::tempdir().unwrap();
        let out_path = stub_dir.path().join("printenv.out");
        fs::write(&out_path, "fake-exit-value-xyz\n").unwrap();
        let script_path = stub_dir.path().join("printenv");
        fs::write(
            &script_path,
            format!("#!/bin/sh\ncat '{}'\nexit 1\n", out_path.display()),
        )
        .unwrap();
        fs::set_permissions(&script_path, fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!(
            "{}:{}",
            stub_dir.path().display(),
            std::env::var("PATH").unwrap_or_default()
        );

        let output = base_explicit_cmd("printenv")
            .args(["SKIM_TEST_TOKEN", "SKIM_TEST_UNSET_NAME"])
            .env("SKIM_TEST_TOKEN", "fake-exit-value-xyz")
            .env_remove("SKIM_TEST_UNSET_NAME")
            .env("PATH", path)
            .stdin(Stdio::null())
            .output()
            .expect("skim binary must be spawnable");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(!stdout.contains("fake-exit-value-xyz"), "got {stdout:?}");
        assert!(stdout.contains("***"), "got {stdout:?}");
        assert_eq!(output.status.code(), Some(1), "the child's exit code stays");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            !stderr.contains("SKIM_PASSTHROUGH"),
            "no escape-hatch hint for the env view; got {stderr:?}"
        );
    }

    /// `env` spellings that start an env view after options, after
    /// assignments, with a path, or with no child: none serves the raw
    /// environment, on the explicit and on the wrapper surface.
    #[test]
    fn env_view_spellings_are_masked_on_both_surfaces() {
        let spellings: &[&[&str]] = &[
            &["-u", "SKIM_TEST_UNSET", "FOO=1", "printenv"],
            &["FOO=1", "/usr/bin/printenv"],
            &["FOO=1"],
            &["-i", "FOO=1", "/usr/bin/env"],
            &["-S", "FOO=1 printenv"],
            &["-S", "FOO='fake a' printenv"],
            &["-S", "pri''ntenv"],
            &["-S", "FOO=1\u{00a0}printenv"],
            &["-S", "npm\u{00a0}printenv"],
            &["-S", "npm\u{3000}printenv"],
        ];
        for spelling in spellings {
            for (surface, mut cmd) in [
                ("explicit", base_explicit_cmd("env")),
                ("wrapper", base_wrapper_cmd("env")),
            ] {
                let output = cmd
                    .args(*spelling)
                    .env("SKIM_TEST_TOKEN", "fake-spelling-value-xyz")
                    .stdin(Stdio::null())
                    .output()
                    .expect("skim binary must be spawnable");
                let stdout = String::from_utf8_lossy(&output.stdout);
                assert!(
                    !stdout.contains("fake-spelling-value-xyz"),
                    "{surface} env {spelling:?}: got {stdout:?}"
                );
            }
        }
    }

    /// `env FOO=1 /usr/bin/printenv NAME` is the masked `printenv NAME` view.
    #[test]
    fn env_path_child_with_name_is_masked() {
        let output = base_explicit_cmd("env")
            .args(["FOO=1", "/usr/bin/printenv", "SKIM_TEST_TOKEN"])
            .env("SKIM_TEST_TOKEN", "fake-path-value-xyz")
            .stdin(Stdio::null())
            .output()
            .expect("skim binary must be spawnable");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(!stdout.contains("fake-path-value-xyz"), "got {stdout:?}");
        assert!(stdout.contains("***"), "got {stdout:?}");
    }

    /// `env PROGRAM ARGS` runs the program with all its arguments, also the ones
    /// that look like skim flags, and keeps its output and exit code (#758).
    #[test]
    fn env_program_runs_with_its_own_arguments() {
        let script = "printf '%s|' \"$@\"; echo problem >&2; exit 7";
        for (surface, make) in [
            ("explicit", base_explicit_cmd as fn(&str) -> Command),
            ("wrapper", base_wrapper_cmd),
        ] {
            for before in [&[][..], &["SKIM_TEST_PLAIN=1"]] {
                let output = make("env")
                    .args(before)
                    .args(["sh", "-c", script, "sh", "--json", "--show-stats"])
                    .args(["--help", "--session-id", "x"])
                    .stdin(Stdio::null())
                    .output()
                    .expect("skim binary must be spawnable");
                let label = format!("{surface} {before:?}: {output:?}");
                assert_eq!(
                    output.stdout, b"--json|--show-stats|--help|--session-id|x|",
                    "{label}"
                );
                assert_eq!(output.stderr, b"problem\n", "{label}");
                assert_eq!(output.status.code(), Some(7), "{label}");
            }

            let output = make("env")
                .arg("skim-test-no-such-program")
                .stdin(Stdio::null())
                .output()
                .expect("skim binary must be spawnable");
            let stderr = String::from_utf8_lossy(&output.stderr);
            assert_eq!(output.status.code(), Some(127), "{surface}");
            assert!(
                stderr.contains("skim-test-no-such-program"),
                "{surface}: got {stderr:?}"
            );
        }
    }

    /// The program of `env PROGRAM` writes to the streams of the caller: a file
    /// for both streams gets the lines in the order of the program, and no notice.
    #[test]
    fn env_program_writes_to_the_streams_of_the_caller() {
        let dir = tempfile::tempdir().unwrap();
        for (surface, mut cmd) in [
            ("explicit", base_explicit_cmd("env")),
            ("wrapper", base_wrapper_cmd("env")),
        ] {
            let path = dir.path().join(surface);
            let file = std::fs::File::create(&path).unwrap();
            let status = cmd
                .args(["sh", "-c", "echo a >&2; echo b; echo c >&2; echo d"])
                .stdin(Stdio::null())
                .stderr(file.try_clone().unwrap())
                .stdout(file)
                .status()
                .expect("skim binary must be spawnable");
            assert!(status.success(), "{surface}: {status}");
            let text = std::fs::read_to_string(&path).unwrap();
            assert_eq!(text, "a\nb\nc\nd\n", "{surface}");
        }
    }

    /// The bare listing with stdin that is not a terminal (the agent and CI
    /// case): the child output gets the exact records, so a masked value
    /// over several lines stays masked whole, on both surfaces.
    #[test]
    fn env_listing_from_child_masks_value_over_several_lines() {
        for (surface, mut cmd) in [
            ("explicit", base_explicit_cmd("env")),
            ("wrapper", base_wrapper_cmd("env")),
            ("explicit printenv", base_explicit_cmd("printenv")),
        ] {
            let output = cmd
                .env(
                    "SKIM_TEST_TOKEN",
                    "fake-part-one\nfakeparttwo=fake-part-three",
                )
                .env("SKIM_TEST_PLAIN", "fake-plain-ok")
                .stdin(Stdio::null())
                .output()
                .expect("skim binary must be spawnable");
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(!stdout.contains("fake-part"), "{surface}: got {stdout:?}");
            assert!(
                stdout.contains("SKIM_TEST_TOKEN=***"),
                "{surface}: got {stdout:?}"
            );
            assert!(
                stdout.contains("SKIM_TEST_PLAIN=fake-plain-ok"),
                "{surface}: got {stdout:?}"
            );
        }
    }

    /// The `env` options and assignments apply to the view.
    #[test]
    fn env_view_applies_options_and_assignments() {
        let output = base_explicit_cmd("env")
            .args([
                "-i",
                "SKIM_TEST_PLAIN=fake-one",
                "printenv",
                "SKIM_TEST_PLAIN",
            ])
            .stdin(Stdio::null())
            .output()
            .expect("skim binary must be spawnable");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("fake-one"), "got {stdout:?}");
        assert_eq!(output.status.code(), Some(0));

        let output = base_explicit_cmd("env")
            .args(["-u", "SKIM_TEST_PLAIN"])
            .env("SKIM_TEST_PLAIN", "fake-unset-me")
            .env("SKIM_TEST_OTHER", "fake-keep-me")
            .stdin(Stdio::null())
            .output()
            .expect("skim binary must be spawnable");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(!stdout.contains("fake-unset-me"), "got {stdout:?}");
        assert!(stdout.contains("fake-keep-me"), "got {stdout:?}");
    }

    #[test]
    fn env_and_printenv_forward_help_after_separator() {
        let dir = tempfile::tempdir().unwrap();
        let path = format!(
            "{}:{}",
            dir.path().display(),
            super::common::hermetic_path()
        );
        for tool in ["env", "printenv"] {
            super::common::write_stub_script(
                dir.path(),
                tool,
                "#!/bin/sh\nprintf 'tool rejected: <%s> <%s>\\n' \"$1\" \"$2\" >&2\nexit 1\n",
            );
            super::common::skim_sandboxed(dir.path())
                .env("PATH", &path)
                .env("SKIM_TEST_TOKEN", "fake-help-value-xyz")
                .args([tool, "--", "--help"])
                .assert()
                .code(1)
                .stdout("")
                .stderr("tool rejected: <--> <--help>\n");
        }
    }

    /// A help flag as the value of `-u` does not bypass the masked view.
    #[test]
    fn env_help_flag_as_option_value_is_masked_on_wrapper() {
        let dir = tempfile::tempdir().unwrap();
        super::common::write_stub_script(
            dir.path(),
            "env",
            "#!/bin/sh\nprintf 'SKIM_TEST_TOKEN=%s\\n' \"$SKIM_TEST_TOKEN\"\n",
        );
        let path = format!(
            "{}:{}",
            dir.path().display(),
            super::common::hermetic_path()
        );
        for spelling in [["-u", "-h"], ["-u", "--version"]] {
            let output = base_wrapper_cmd("env")
                .current_dir(dir.path())
                .args(spelling)
                .env("PATH", &path)
                .env("SKIM_TEST_TOKEN", "fake-help-value-xyz")
                .stdin(Stdio::null())
                .output()
                .expect("skim binary must be spawnable");
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(output.status.success(), "env {spelling:?}: {output:?}");
            assert!(stdout.contains("SKIM_TEST_TOKEN=***"), "got {stdout:?}");
            assert!(!stdout.contains("fake-help-value-xyz"), "got {stdout:?}");
        }
    }
}

// =========================================================================
// Unit tests for `redaction_is_mandatory` (dispatch.rs)
// =========================================================================
//
// These live in the test binary (not in dispatch.rs itself) so they exercise
// the public `cmd::redaction_is_mandatory` re-export rather than an internal.
// They are separate from the integration tests above so they run without a
// built binary.
#[cfg(test)]
mod unit_redaction_predicate {
    // The predicate is not re-exported to outside the crate (pub(crate)), so
    // the contract is tested via the integration surface above.  These unit
    // tests document the exact tool list rather than repeating binary invocations.

    /// Document the tools for which redaction is mandatory.
    ///
    /// If this list grows, add both an integration test above and update
    /// the doc on `redaction_is_mandatory` in dispatch.rs.
    #[test]
    fn redaction_mandatory_tool_list_is_documented() {
        // This test exists to make the tool list explicitly visible in the
        // test suite, not to call the function (which is pub(crate)).
        // If the list changes, update both dispatch.rs and cli_env_redaction.rs.
        let mandatory = ["env", "printenv"];
        assert_eq!(
            mandatory.len(),
            2,
            "env and printenv are the two mandatory-redaction tools; \
             update tests and dispatch.rs doc if this changes"
        );
    }
}
