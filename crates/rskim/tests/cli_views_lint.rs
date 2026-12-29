//! The short view of eslint, ruff and swiftlint has the message of each finding.
//!
//! Skim starts these linters as typed. So the text of the tool is there if the view is
//! not clearly shorter, and `skim <linter>` and the after-run hook give the same view.
//!
//! The reports of ESLint 8.57.1 and ruff 0.15.6 are recorded. The report of SwiftLint has
//! the form of its default reporter (`XcodeReporter`).
#![cfg(unix)]

use std::process::Output;

use serde_json::json;
use tempfile::TempDir;
mod common;

const COUNTS: [usize; 3] = [1, 10, 50];

const COMPRESSED: &str = "[skim] compressed output (exit 1). SKIM_PASSTHROUGH=1 for full output.\n";

fn report(name: &str) -> String {
    let path = format!(
        "{}/tests/fixtures/cmd/lint/messages/{name}.txt",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{path}: {error}"))
}

/// Run `skim <argv>` with a fake tool that saves its arguments and prints `stdout`.
fn skim_with(argv: &[&str], stdout: &str, code: i32) -> (Output, String) {
    let dir = TempDir::new().expect("tempdir");
    let path = |name: &str| dir.path().join(name);
    std::fs::write(path("answer"), stdout).expect("answer");
    let script = format!(
        "#!/bin/sh\necho \"$*\" > '{}'\ncat '{}'\nexit {code}\n",
        path("args").display(),
        path("answer").display()
    );
    common::write_stub_script(dir.path(), argv[0], &script);
    let output = common::skim_sandboxed_std(dir.path(), &common::skim_bin())
        .args(argv)
        .env("PATH", common::stub_path(dir.path()))
        .stdin(std::process::Stdio::null())
        .output()
        .expect("skim must start");
    let args = std::fs::read_to_string(path("args")).expect("the tool ran");
    (output, args.trim_end().to_string())
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The stdout that the after-run hook of auto mode gives for a run that passed.
fn after_run(command: &str, stdout: &str) -> String {
    let home = TempDir::new().expect("tempdir");
    let input = json!({
        "session_id": "s", "transcript_path": "/t", "cwd": "/work",
        "permission_mode": "auto", "hook_event_name": "PostToolUse", "tool_name": "Bash",
        "tool_input": {"command": command},
        "tool_response": {
            "stdout": stdout, "stderr": "", "interrupted": false, "isImage": false,
        },
    });
    let output = common::skim_sandboxed(home.path())
        .args(["rewrite", "--hook", "--agent", "claude-code"])
        .env("PATH", common::rewrite_stub_path())
        .write_stdin(input.to_string())
        .output()
        .expect("skim must start");
    if output.stdout.is_empty() {
        return stdout.to_string();
    }
    let answer: serde_json::Value = serde_json::from_slice(&output.stdout).expect("JSON");
    let served = &answer["hookSpecificOutput"]["updatedToolOutput"]["stdout"];
    served.as_str().expect("stdout").to_string()
}

/// The message of each finding, as the report has it.
fn messages(tool: &str, report: &str) -> Vec<String> {
    let of_line = |line: &str| -> Option<String> {
        let message = match tool {
            "eslint" => {
                let (place, rest) = line.strip_prefix("  ")?.trim_start().split_once(' ')?;
                place.split_once(':')?.0.parse::<u32>().ok()?;
                let (_, rest) = rest.trim_start().split_once(' ')?;
                rest.trim_start().split_once("  ")?.0
            }
            "ruff" => {
                let (code, rest) = line.split_once(' ')?;
                let is_code = code.starts_with(['E', 'F']) && code.ends_with(char::is_numeric);
                is_code.then_some(rest)?
            }
            _ => {
                line.split_once(": ")?
                    .1
                    .split_once(": ")?
                    .1
                    .rsplit_once(" (")?
                    .0
            }
        };
        Some(message.to_string())
    };
    report.lines().filter_map(of_line).collect()
}

const LINTERS: [(&str, &[&str]); 3] = [
    ("eslint", &["eslint", "src"]),
    ("ruff", &["ruff", "check", "src"]),
    ("swiftlint", &["swiftlint", "lint"]),
];

fn squeezed(text: &str) -> usize {
    text.split_whitespace().map(|word| word.len() + 1).sum()
}

#[test]
fn each_message_shows_on_both_ways() {
    for (tool, argv) in LINTERS {
        for count in COUNTS {
            let raw = report(&format!("{tool}_{count}"));
            let messages = messages(tool, &raw);
            assert_eq!(messages.len(), count, "{tool}: the test reads each message");

            let (failed, args) = skim_with(argv, &raw, 1);
            let (passed, _) = skim_with(argv, &raw, 0);
            let served = [
                text(&failed.stdout),
                text(&passed.stdout),
                after_run(&argv.join(" "), &raw),
            ];

            assert_eq!(failed.status.code(), Some(1), "{tool} {count}");
            assert_eq!(args, argv[1..].join(" "), "{tool} runs as typed");
            for shown in &served {
                for message in &messages {
                    assert!(
                        shown.contains(message),
                        "{tool} {count}: {message}\n{shown}"
                    );
                }
                let is_short = squeezed(shown) * 4 <= squeezed(&raw) * 3;
                assert!(*shown == raw || is_short, "{tool} {count}:\n{shown}");
            }
            assert_eq!(served[0], served[1], "{tool} {count}");
            // The marker of the hook costs more than the view of one ruff finding saves.
            let same = served[1].trim_end() == served[2].trim_end();
            assert!(same || served[2] == raw, "{tool} {count}:\n{}", served[2]);
        }
    }
}

#[test]
fn one_finding_shows_as_the_text_of_the_tool() {
    for (tool, argv) in [LINTERS[0], LINTERS[2]] {
        let raw = report(&format!("{tool}_1"));
        let (run, _) = skim_with(argv, &raw, 1);
        assert_eq!((text(&run.stdout), text(&run.stderr)), (raw, String::new()));
    }
}

/// The text of ESLint has one short line for each finding, so mixed findings have no view.
#[test]
fn fifty_findings_get_a_short_view() {
    for (tool, argv) in [LINTERS[1], LINTERS[2]] {
        let raw = report(&format!("{tool}_50"));
        let (run, _) = skim_with(argv, &raw, 1);
        let shown = text(&run.stdout);
        assert!(shown.starts_with(&format!("{tool} ")), "{tool}: {shown}");
        assert!(shown.len() < raw.len(), "{tool}: {shown}");
    }
}

const PATH: &str = "/work/storefront/packages/checkout/src/components/form.js";

/// The view has each fact of the text, so no hint about more output follows.
#[test]
fn an_eslint_message_that_repeats_shows_one_time_with_each_place() {
    let findings: String = [(3, 10), (5, 12), (40, 7), (41, 7), (52, 1), (60, 3)]
        .map(|(line, column)| {
            format!(
                "  {line}:{column}  error  Unexpected any. Specify a different type  \
                 @typescript-eslint/no-explicit-any\n"
            )
        })
        .concat();
    let raw = format!(
        "\n{PATH}\n{findings}  70:1  warning  Unexpected console statement  no-console\n\n\
         ✖ 7 problems (6 errors, 1 warning)\n  \
         6 errors and 0 warnings potentially fixable with the `--fix` option.\n\n"
    );

    let (run, _) = skim_with(&["eslint", "src"], &raw, 1);

    let view = format!(
        "eslint 6 errors, 1 warnings\n{PATH}\n \
         3:10 5:12 40:7 41:7 52:1 60:3 error: Unexpected any. Specify a different type \
         [@typescript-eslint/no-explicit-any]\n \
         70:1 warning: Unexpected console statement [no-console]\n\
         6 errors and 0 warnings potentially fixable with the `--fix` option.\n"
    );
    assert_eq!(
        (text(&run.stdout), text(&run.stderr)),
        (view, String::new())
    );
}

/// The path of each file shows below the message if that is shorter.
#[test]
fn a_swiftlint_message_in_many_files_shows_one_time() {
    let raw: String = (1..=6)
        .map(|n| {
            format!(
                "/w/Sources/View{n}.swift:{n}:4: error: Force Cast Violation: Force casts \
                 should be avoided (force_cast)\n"
            )
        })
        .collect();

    let (run, _) = skim_with(&["swiftlint"], &raw, 2);

    let files: String = (1..=6)
        .map(|n| format!(" /w/Sources/View{n}.swift:{n}:4\n"))
        .collect();
    let view = format!(
        "swiftlint 6 errors, 0 warnings\nForce Cast Violation: Force casts should be avoided \
         [force_cast]\n{files}"
    );
    assert_eq!(
        (text(&run.stdout), text(&run.stderr)),
        (view, String::new())
    );
}

/// The view of the default format of ruff has no source lines, so the hint shows.
#[test]
fn a_ruff_view_has_the_message_and_the_place_of_each_finding() {
    let raw = report("ruff_10");
    let (run, _) = skim_with(&["ruff", "check", "src"], &raw, 1);
    let shown = text(&run.stdout);
    assert!(shown.starts_with("ruff 10 errors, 0 warnings\n"), "{shown}");
    assert!(
        shown.contains("Undefined name `undefined_handler2` [F821]"),
        "{shown}"
    );
    assert!(shown.contains("fixable with the `--fix` option"), "{shown}");
    assert_eq!(text(&run.stderr), COMPRESSED);
}

/// A file that ruff can not parse: the reader gets the text of ruff, not JSON.
#[test]
fn a_ruff_syntax_error_shows_as_the_text_of_ruff() {
    let raw = report("ruff_syntax_error");
    let (run, args) = skim_with(&["ruff", "check", "."], &raw, 1);
    assert_eq!(args, "check .", "skim asks for no JSON");
    assert_eq!(
        (text(&run.stdout), text(&run.stderr)),
        (raw.clone(), String::new())
    );
    assert_eq!(after_run("ruff check .", &raw), raw);
}

/// A line that skim does not know can be the cause of the failure.
#[test]
fn a_report_with_an_unknown_line_stays_as_it_is() {
    for (tool, argv) in LINTERS {
        let raw = format!("{}cause-of-the-state-4711\n", report(&format!("{tool}_50")));
        let (run, _) = skim_with(argv, &raw, 1);
        assert_eq!(text(&run.stdout), raw, "{tool}");
    }
}

/// Prettier 3 writes the file names to stderr. This text shows as it is.
#[test]
fn a_failed_prettier_check_shows_as_the_text_of_prettier() {
    let dir = TempDir::new().expect("tempdir");
    // Recorded from prettier 3.10.3.
    let stdout = "Checking formatting...\n";
    let stderr = "[warn] src/f1.js\n[warn] src/f2.js\n[warn] Code style issues found in 2 \
                  files. Run Prettier with --write to fix.\n";
    common::make_stub(dir.path(), "prettier", stdout, stderr, 1);

    let run = common::skim_sandboxed_std(dir.path(), &common::skim_bin())
        .args(["prettier", "--check", "src"])
        .env("PATH", common::stub_path(dir.path()))
        .stdin(std::process::Stdio::null())
        .output()
        .expect("skim must start");

    assert_eq!(run.status.code(), Some(1));
    assert_eq!(
        (text(&run.stdout), text(&run.stderr)),
        (stdout.into(), stderr.into())
    );
}
