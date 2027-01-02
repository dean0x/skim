//! An argument, or the program path, that is not valid UTF-8 (issue #720).
//!
//! Skim reads its arguments as text. A command of skim itself refuses such an
//! argument with a usage error. Where skim stands in for a tool, on the wrapper
//! surface and for `skim <tool>`, the tool gets the same bytes as without skim.

#![cfg(unix)]

mod common;

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Command, Output};

/// A text that is not valid UTF-8 and has a control character.
const BAD: &[u8] = b"bad\xff\x1b.ts";

fn os(bytes: &[u8]) -> OsString {
    OsStr::from_bytes(bytes).to_os_string()
}

/// `words`, then the argument that is not valid UTF-8.
fn with_bad(words: &[&str]) -> Vec<OsString> {
    words.iter().map(OsString::from).chain([os(BAD)]).collect()
}

fn skim(home: &Path) -> Command {
    common::skim_sandboxed_std(home, &common::skim_bin())
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

/// Exit 2, and a message that names the problem without raw bytes.
fn assert_usage_error(output: &Output, label: &str) {
    let text = stderr(output);
    assert_eq!(output.status.code(), Some(2), "{label}: {text}");
    assert!(text.contains("is not valid UTF-8"), "{label}: {text}");
    assert!(!text.contains("panicked"), "{label}: {text}");
    assert!(!output.stderr.contains(&0x1b), "{label}: raw escape byte");
    assert!(!output.stderr.contains(&0xff), "{label}: raw 0xFF byte");
}

/// A stub for `tool` that writes each argument in its own line, then exits 7.
fn argument_stub(dir: &Path, tool: &str) -> String {
    common::write_stub_script(
        dir,
        tool,
        "#!/bin/sh\nfor a in \"$@\"; do printf '%s\\n' \"$a\"; done\nexit 7\n",
    );
    common::stub_path(dir)
}

fn lines(args: &[OsString]) -> Vec<u8> {
    args.iter()
        .flat_map(|a| a.as_bytes().iter().copied().chain(*b"\n"))
        .collect()
}

#[test]
fn a_command_of_skim_refuses_the_argument_with_exit_2() {
    let home = tempfile::tempdir().unwrap();
    for (words, prefix) in [
        (&[][..], "skim: argument 1 "),
        (&["--mode", "types"][..], "skim: argument 3 "),
        (&["search"][..], "skim search: argument 2 "),
        (&["graph", "callers"][..], "skim graph: argument 3 "),
        (&["heatmap"][..], "skim heatmap: argument 2 "),
        (&["stats"][..], "skim stats: argument 2 "),
        (&["log"][..], "skim log: argument 2 "),
        (&["rewrite"][..], "skim rewrite: argument 2 "),
        (&["init", "--dry-run"][..], "skim init: argument 3 "),
    ] {
        let output = skim(home.path()).args(with_bad(words)).output().unwrap();
        assert_usage_error(&output, &words.join(" "));
        assert!(output.stdout.is_empty(), "{words:?} wrote stdout");
        assert!(
            stderr(&output).starts_with(prefix),
            "{words:?}: {}",
            stderr(&output)
        );
    }
}

#[test]
fn the_message_shows_the_argument_with_escapes() {
    let home = tempfile::tempdir().unwrap();
    let output = skim(home.path())
        .args(with_bad(&["search"]))
        .output()
        .unwrap();
    assert_eq!(
        stderr(&output),
        "skim search: argument 2 is not valid UTF-8: \"bad\\xFF\\u{1b}.ts\"\n"
    );
}

#[test]
fn json_commands_print_the_error_object() {
    let home = tempfile::tempdir().unwrap();
    for words in [
        &["search", "--json"][..],
        &["graph", "callers", "--json"][..],
    ] {
        let output = skim(home.path()).args(with_bad(words)).output().unwrap();
        assert_usage_error(&output, &words.join(" "));
        let object: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let message = object["error"].as_str().unwrap();
        assert_eq!(object.as_object().unwrap().len(), 1);
        assert!(message.contains("is not valid UTF-8"), "{message}");
    }
    // After `--`, the flag is a word of the query.
    let args = [
        OsStr::new("search"),
        OsStr::from_bytes(BAD),
        OsStr::new("--"),
        OsStr::new("--json"),
    ];
    let output = skim(home.path()).args(args).output().unwrap();
    assert_usage_error(&output, "search -- --json");
    assert!(output.stdout.is_empty());
}

/// Exit 2 of a hook blocks the command of the agent, and stderr shows as an error.
#[test]
fn the_hook_stays_silent_and_lets_the_command_run() {
    let home = tempfile::tempdir().unwrap();
    let output = skim(home.path())
        .args(with_bad(&["rewrite", "--hook"]))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty(), "{}", stderr(&output));
    let log_path = home.path().join(".cache/skim/hook.log");
    let log = std::fs::read_to_string(log_path).unwrap();
    assert_eq!(log.lines().count(), 1, "{log}");
    assert!(log.contains("argument 3 is not valid UTF-8"), "{log}");
}

#[test]
fn a_tool_gets_the_same_bytes_on_both_surfaces() {
    let home = tempfile::tempdir().unwrap();
    let stubs = tempfile::tempdir().unwrap();
    let path = argument_stub(stubs.path(), "git");
    let args = with_bad(&["log", "-n", "1", "--"]);

    let wrapper = skim(home.path())
        .arg0("git")
        .args(&args)
        .env("PATH", &path)
        .output()
        .unwrap();
    let typed = skim(home.path())
        .arg("git")
        .args(&args)
        .env("PATH", &path)
        .output()
        .unwrap();
    for (label, output) in [("wrapper", wrapper), ("typed", typed)] {
        assert_eq!(
            output.status.code(),
            Some(7),
            "{label}: {}",
            stderr(&output)
        );
        assert_eq!(output.stdout, lines(&args), "{label}");
        assert!(output.stderr.is_empty(), "{label}: {}", stderr(&output));
    }
}

/// The tool does not know a flag of skim, so the command cannot go to it unchanged.
#[test]
fn a_typed_tool_with_a_flag_of_skim_is_a_usage_error() {
    let home = tempfile::tempdir().unwrap();
    let stubs = tempfile::tempdir().unwrap();
    let path = argument_stub(stubs.path(), "git");
    for flag in ["--show-stats", "--tokens=5", "--json", "--session-id=a"] {
        let output = skim(home.path())
            .args(with_bad(&["git", "log", flag]))
            .env("PATH", &path)
            .output()
            .unwrap();
        assert_usage_error(&output, flag);
        assert!(output.stdout.is_empty(), "{flag}: the tool ran");
    }
    for flag in ["--show-stats", "--commit", "--passthrough"] {
        let output = skim(home.path())
            .args(with_bad(&[flag, "git", "log"]))
            .env("PATH", &path)
            .output()
            .unwrap();
        assert_usage_error(&output, flag);
        assert!(output.stdout.is_empty(), "{flag} before git: the tool ran");
    }
    let path = argument_stub(stubs.path(), "prettier");
    let output = skim(home.path())
        .args(with_bad(&["prettier", "--check", "--via-npx"]))
        .env("PATH", &path)
        .output()
        .unwrap();
    assert_usage_error(&output, "--via-npx");
    assert!(output.stdout.is_empty(), "--via-npx: the tool ran");
}

/// After `--`, each word is data of the tool.
#[test]
fn a_flag_of_skim_after_the_separator_goes_to_the_tool() {
    let home = tempfile::tempdir().unwrap();
    let stubs = tempfile::tempdir().unwrap();
    let path = argument_stub(stubs.path(), "git");
    let args = with_bad(&["log", "--", "--session-id=a", "--show-stats"]);
    let output = skim(home.path())
        .arg("git")
        .args(&args)
        .env("PATH", path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7), "{}", stderr(&output));
    assert_eq!(output.stdout, lines(&args));
}

/// An argument of a tool can hold a credential, for example in a URL.
#[test]
fn the_message_for_a_tool_does_not_show_the_argument() {
    let home = tempfile::tempdir().unwrap();
    let output = skim(home.path())
        .args(["git", "fetch", "--show-stats"])
        .arg(os(b"https://user:hunter2@example.invalid/\xff"))
        .output()
        .unwrap();
    assert_usage_error(&output, "git");
    assert!(!stderr(&output).contains("hunter2"), "{}", stderr(&output));
}

/// Skim masks the output of these two tools, so they never run without it. The
/// message does not show the argument, because it can hold a credential.
#[test]
fn env_and_printenv_do_not_run_and_do_not_show_the_argument() {
    let home = tempfile::tempdir().unwrap();
    for tool in ["env", "printenv"] {
        let stubs = tempfile::tempdir().unwrap();
        let path = argument_stub(stubs.path(), tool);
        let secret = os(b"API_TOKEN=hunter2\xff");
        for passthrough in ["0", "1"] {
            let wrapper = skim(home.path())
                .arg0(tool)
                .arg(&secret)
                .env("PATH", &path)
                .env("SKIM_PASSTHROUGH", passthrough)
                .output()
                .unwrap();
            let typed = skim(home.path())
                .arg(tool)
                .arg(&secret)
                .env("PATH", &path)
                .env("SKIM_PASSTHROUGH", passthrough)
                .output()
                .unwrap();
            for output in [wrapper, typed] {
                assert_usage_error(&output, tool);
                assert!(output.stdout.is_empty(), "{tool}: the tool ran");
                assert!(!stderr(&output).contains("hunter2"), "{}", stderr(&output));
            }
        }
    }
}

#[test]
fn a_tool_that_is_not_installed_gives_exit_127() {
    let home = tempfile::tempdir().unwrap();
    let empty = tempfile::tempdir().unwrap();
    let output = skim(home.path())
        .arg0("git")
        .args(with_bad(&["log"]))
        .env("PATH", empty.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(127), "{}", stderr(&output));
    assert!(stderr(&output).contains("git not found on PATH"));
}

#[test]
fn a_program_path_that_is_not_utf8_changes_nothing() {
    let home = tempfile::tempdir().unwrap();
    let source = home.path().join("a.ts");
    std::fs::write(&source, "export function f(): number { return 1; }\n").unwrap();
    let plain = skim(home.path()).arg(&source).output().unwrap();
    assert!(plain.status.success());
    for name in [&b"/opt/\xff/skim"[..], b"/opt/sk\xffim", b"\xff"] {
        let output = skim(home.path())
            .arg0(OsStr::from_bytes(name))
            .arg(&source)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
        assert_eq!(output.stdout, plain.stdout);

        let output = skim(home.path())
            .arg0(OsStr::from_bytes(name))
            .arg("--bogus")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{}", stderr(&output));
    }

    // A wrapper in such a folder still stands in for its tool.
    let stubs = tempfile::tempdir().unwrap();
    let path = argument_stub(stubs.path(), "git");
    let args = with_bad(&["log"]);
    let output = skim(home.path())
        .arg0(OsStr::from_bytes(b"/opt/\xff/git"))
        .args(&args)
        .env("PATH", path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7), "{}", stderr(&output));
    assert_eq!(output.stdout, lines(&args));
}

/// The refusal of a chain of starts reads the program name too.
#[test]
fn a_refused_start_with_such_a_program_path_does_not_panic() {
    let home = tempfile::tempdir().unwrap();
    let output = skim(home.path())
        .arg0(OsStr::from_bytes(b"/opt/\xff"))
        .arg("--version")
        .env("SKIM_DEPTH", "4000000000")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(126), "{}", stderr(&output));
    assert!(!stderr(&output).contains("panicked"), "{}", stderr(&output));
}

/// Only Linux file systems keep such a folder name. macOS refuses it.
#[cfg(target_os = "linux")]
#[test]
fn skim_runs_from_a_folder_that_is_not_utf8() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join(OsStr::from_bytes(b"bin\xff"));
    std::fs::create_dir(&folder).unwrap();
    for name in ["skim", "git"] {
        std::os::unix::fs::symlink(common::skim_bin(), folder.join(name)).unwrap();
    }
    let output = common::skim_sandboxed_std(home.path(), &folder.join("skim"))
        .arg("--version")
        .env("SKIM_DEBUG", "1")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));

    let stubs = tempfile::tempdir().unwrap();
    let mut path = folder.clone().into_os_string();
    path.push(":");
    path.push(argument_stub(stubs.path(), "git"));
    let args = with_bad(&["log"]);
    let output = common::skim_sandboxed_std(home.path(), &folder.join("git"))
        .args(&args)
        .env("PATH", path)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7), "{}", stderr(&output));
    assert_eq!(output.stdout, lines(&args));
}
