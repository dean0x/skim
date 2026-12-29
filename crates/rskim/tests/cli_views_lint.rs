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

/// The lines that npm 10 prints on stdout before `eslint src`. A package without a name or
/// a version gets the second form.
const NPM_HEADERS: [&str; 2] = [
    "\n> pkg@1.0.0 lint\n> eslint src\n\n",
    "\n> lint\n> eslint src\n\n",
];

/// Run `skim <argv>` with a fake tool that saves its arguments and prints `stdout`.
fn skim_with(argv: &[&str], stdout: &str, code: i32) -> (Output, String) {
    skim_with_stderr(argv, stdout, "", code)
}

fn skim_with_stderr(argv: &[&str], stdout: &str, stderr: &str, code: i32) -> (Output, String) {
    let dir = TempDir::new().expect("tempdir");
    let path = |name: &str| dir.path().join(name);
    std::fs::write(path("answer"), stdout).expect("answer");
    std::fs::write(path("error"), stderr).expect("error");
    std::fs::write(path("package.json"), r#"{"scripts":{"lint":"eslint src"}}"#)
        .expect("package.json");
    let script = format!(
        "#!/bin/sh\necho \"$*\" > '{}'\ncat '{}'\ncat '{}' >&2\nexit {code}\n",
        path("args").display(),
        path("answer").display(),
        path("error").display()
    );
    common::write_stub_script(dir.path(), argv[0], &script);
    let output = common::skim_sandboxed_std(dir.path(), &common::skim_bin())
        .args(argv)
        .env("PATH", common::stub_path(dir.path()))
        .current_dir(dir.path())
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

/// The name of a linter, its command, and its exit code for a run with an error.
const LINTERS: [(&str, &[&str], i32); 3] = [
    ("eslint", &["eslint", "src"], 1),
    ("ruff", &["ruff", "check", "src"], 1),
    ("swiftlint", &["swiftlint", "lint"], 2),
];

fn squeezed(text: &str) -> usize {
    text.split_whitespace().map(|word| word.len() + 1).sum()
}

#[test]
fn each_message_shows_on_both_ways() {
    for (tool, argv, code) in LINTERS {
        for count in COUNTS {
            let raw = report(&format!("{tool}_{count}"));
            let messages = messages(tool, &raw);
            assert_eq!(messages.len(), count, "{tool}: the test reads each message");

            let (failed, args) = skim_with(argv, &raw, code);
            let (passed, _) = skim_with(argv, &raw, 0);
            let served = [
                text(&failed.stdout),
                text(&passed.stdout),
                after_run(&argv.join(" "), &raw),
            ];

            assert_eq!(failed.status.code(), Some(code), "{tool} {count}");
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
    for (tool, argv, code) in [LINTERS[0], LINTERS[2]] {
        let raw = report(&format!("{tool}_1"));
        let (run, _) = skim_with(argv, &raw, code);
        assert_eq!((text(&run.stdout), text(&run.stderr)), (raw, String::new()));
    }
}

/// The text of ESLint has one short line for each finding, so mixed findings have no view.
#[test]
fn fifty_findings_get_a_short_view() {
    for (tool, argv, code) in [LINTERS[1], LINTERS[2]] {
        let raw = report(&format!("{tool}_50"));
        let (run, _) = skim_with(argv, &raw, code);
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
    for (tool, argv, code) in LINTERS {
        let raw = format!("{}cause-of-the-state-4711\n", report(&format!("{tool}_50")));
        let (run, _) = skim_with(argv, &raw, code);
        assert_eq!(text(&run.stdout), raw, "{tool}");
    }
}

/// The reader of `--json` gets the data of each run, also if a text view is not clearly
/// shorter than the text of the tool.
#[test]
fn the_json_view_has_the_findings_of_a_report_that_has_no_text_view() {
    let raw = report("eslint_10");
    let messages = messages("eslint", &raw);
    let of_npm = NPM_HEADERS.map(|header| format!("{header}{raw}"));

    for raw in &of_npm {
        let (text_run, _) = skim_with(&["npm", "run", "lint"], raw, 1);
        assert_eq!(text(&text_run.stdout), *raw);
    }

    for (argv, raw) in [
        (&["eslint", "src", "--json"][..], &raw),
        (&["npm", "run", "lint", "--json"], &of_npm[0]),
        (&["npm", "run", "lint", "--json"], &of_npm[1]),
    ] {
        let (run, _) = skim_with(argv, raw, 1);
        let shown = text(&run.stdout);
        assert_eq!(run.status.code(), Some(1), "{argv:?}");
        assert!(!shown.contains("passthrough"), "{argv:?}: {shown}");
        for message in &messages {
            assert!(shown.contains(message), "{argv:?}: {message}\n{shown}");
        }
    }
}

/// Npm prints its two lines before the report, and the view shows as without them.
#[test]
fn a_failed_npm_script_gets_the_view_of_eslint() {
    let findings: String = (1..=12)
        .map(|line| {
            format!("  {line}:1  error  Unexpected var, use let or const instead  no-var\n")
        })
        .collect();
    let report = format!("\n/w/a.js\n{findings}\n✖ 12 problems (12 errors, 0 warnings)\n\n");
    let (run, _) = skim_with(&["eslint", "src"], &report, 1);
    let view = text(&run.stdout);
    assert!(view.starts_with("eslint 12 errors, 0 warnings\n"), "{view}");
    for header in NPM_HEADERS {
        let (run, _) = skim_with(&["npm", "run", "lint"], &format!("{header}{report}"), 1);
        assert_eq!(text(&run.stdout).trim_end(), view.trim_end(), "{header}");
        assert_eq!(text(&run.stderr), COMPRESSED, "{header}");
    }
}

/// A rule of the React Compiler, with the lines that ESLint 8.57.1 prints for it, and other
/// findings, so that a view is clearly shorter.
fn react_compiler_report(severity: &str) -> String {
    let findings: String = (5..=20)
        .map(|line| format!("  {line}:3   {severity}  Unexpected console statement  no-console\n"))
        .collect();
    let totals = match severity {
        "error" => "34 errors, 0 warnings",
        _ => "0 errors, 34 warnings",
    };
    format!(
        "\n/w/src/table.js\n  4:17  {severity}  Compilation Skipped: Use of incompatible library\n\n\
         This API returns functions which cannot be memoized without leading to stale UI.\n\n\
         /w/src/table.js:4:17\n  2 | export function DataTable(props) {{\n  \
         3 |   const data = props.data;\n> 4 |   const table = useReactTable({{ data }});\n    \
         |                 ^^^^^^^^^^^^^ TanStack Table's API returns functions that cannot be \
         memoized safely\n  5 |   const first = 1;  react-hooks/incompatible-library\n\
         {findings}\n/w/src/zed.js\n  4:1   {severity}  Unexpected var  no-var\n{findings}\n\
         ✖ 34 problems ({totals})\n\n"
    )
}

/// The lines of a message can look like the path of a file or like a finding. Then the text
/// of the tool shows on each way, because a view could give a finding a wrong file or rule.
#[test]
fn a_message_with_more_lines_shows_as_the_text_of_the_tool() {
    let many = |line: &str| line.repeat(20);
    let eslint = |message: &str| {
        let findings = many("  8:1  error  Unexpected console statement  no-console\n");
        format!(
            "\n/w/a.js\n  1:1  error  {message}\n{findings}\n/w/b.js\n{findings}\n\
             ✖ 41 problems (41 errors, 0 warnings)\n\n"
        )
    };
    let cases: [(&[&str], String, i32); 7] = [
        (LINTERS[0].1, react_compiler_report("error"), 1),
        (LINTERS[0].1, react_compiler_report("warning"), 0),
        (
            LINTERS[0].1,
            eslint("Do not use debugger. See\n/docs/lint/debugger.md  no-restricted-syntax"),
            1,
        ),
        (LINTERS[0].1, eslint("First line\n  second line  no-foo"), 1),
        (LINTERS[0].1, eslint("First line\n  second line  no-foo"), 0),
        // Recorded from ruff 0.15.6 with `banned-api` texts of the project.
        (
            &["ruff", "check", "--output-format", "concise"],
            format!(
                "m.py:2:8: TID251 `yaml` is banned: First\nhelp: see the docs\n{}\
                 Found 21 errors.\n",
                many("m.py:5:5: D103 Missing docstring in public function\n")
            ),
            1,
        ),
        (
            LINTERS[2].1,
            format!(
                "{}/w/B.swift:3:4: warning: No Print Violation: Use the log (docs)\n\
                 not print (no-print)\n",
                many(
                    "/w/A.swift:1:1: warning: Line Length Violation: Line is long (line_length)\n"
                )
            ),
            0,
        ),
    ];
    for (argv, raw, code) in cases {
        let (run, _) = skim_with(argv, &raw, code);
        assert_eq!(text(&run.stdout), raw, "{argv:?} {code}");
        assert_eq!(text(&run.stderr), "", "{argv:?} {code}");
        assert_eq!(after_run(&argv.join(" "), &raw), raw, "{argv:?}");

        let (run, _) = skim_with(&[argv, &["--json"]].concat(), &raw, code);
        let data: serde_json::Value = serde_json::from_slice(&run.stdout).expect("JSON");
        assert_eq!(data["tier"], "passthrough", "{argv:?} {code}");
        assert_eq!(data["raw"], raw, "{argv:?} {code}");

        if argv[0] == "eslint" {
            for header in NPM_HEADERS {
                let raw = format!("{header}{raw}");
                let (run, _) = skim_with(&["npm", "run", "lint"], &raw, code);
                assert_eq!(text(&run.stdout), raw, "npm {code}");
            }
        }
    }
}

/// The second place of a finding is a line of ruff 0.15 that a view leaves out.
#[test]
fn a_ruff_finding_with_a_second_place_has_a_view() {
    let raw = report("ruff_second_place");
    let (run, _) = skim_with(&["ruff", "check", "m.py"], &raw, 1);
    let shown = text(&run.stdout);
    // The place that ruff gives for `g` is the first definition. The marks have line 4.
    let view = "ruff 3 errors, 0 warnings\nm.py\n \
                4 Redefinition of unused `g` from line 2 [F811]\n \
                19:9 Redefinition of unused `f` from line 8 [F811]\n \
                24:12 [*] `yaml` imported but unused [F401]\n\
                [*] 1 fixable with the `--fix` option.\n";
    assert_eq!(shown, view);
    assert_eq!(text(&run.stderr), COMPRESSED);

    let (run, _) = skim_with(&["ruff", "check", "m.py", "--json"], &raw, 1);
    let data: serde_json::Value = serde_json::from_slice(&run.stdout).expect("JSON");
    assert_eq!(
        (&data["tool"], &data["errors"]),
        (&json!("ruff"), &json!(3))
    );
}

/// The view of a run that passed has the same line about the source lines that it leaves
/// out. A view that has each fact has no such line.
#[test]
fn a_passed_run_says_that_its_view_hides_source_lines() {
    let hint = COMPRESSED.replace("exit 1", "exit 0");
    let full = report("ruff_10");
    let (run, _) = skim_with(&["ruff", "check", "--exit-zero", "src"], &full, 0);
    assert!(text(&run.stdout).starts_with("ruff 10 errors, 0 warnings\n"));
    assert_eq!(text(&run.stderr), hint);

    let concise: String = (1..=10)
        .map(|n| format!("src/a.py:{n}:1: E402 Module level import not at top of file\n"))
        .collect();
    let concise = format!("{concise}Found 10 errors.\n");
    let swiftlint = report("swiftlint_50");
    for (argv, raw) in [(LINTERS[1].1, concise), (LINTERS[2].1, swiftlint)] {
        let (run, _) = skim_with(argv, &raw, 0);
        assert!(text(&run.stdout).starts_with(&format!("{} ", argv[0])));
        assert_eq!(text(&run.stderr), "", "{argv:?}");
    }
}

/// A run without a finding has data too: the text of such a run has no counts.
#[test]
fn the_json_view_of_a_clean_run_has_the_counts() {
    let clean = "All checks passed!\n";
    let cases: [(&[&str], &str, &str); 4] = [
        (&["eslint", "src"], "", ""),
        (&["ruff", "check", "src"], clean, ""),
        (&["ruff", "check", "--quiet", "src"], "", ""),
        (&["swiftlint", "lint", "--quiet"], "", ""),
    ];
    for (argv, stdout, stderr) in cases {
        let with_json = [argv, &["--json"]].concat();
        let (run, _) = skim_with_stderr(&with_json, stdout, stderr, 0);
        let data: serde_json::Value = serde_json::from_slice(&run.stdout).expect("JSON");
        assert_eq!(data["tool"], argv[0]);
        assert_eq!((&data["errors"], &data["warnings"]), (&json!(0), &json!(0)));

        // Without `--json`, the text of the tool shows.
        let (run, _) = skim_with(argv, stdout, 0);
        assert_eq!(text(&run.stdout), stdout, "{argv:?}");
    }

    // Such a run does not say that there is no finding: it failed, or its report is in a
    // file, or it leaves findings out.
    let unknown: [(&[&str], &str, i32); 6] = [
        // `RUFF_OUTPUT_FILE` can put the report in a file.
        (&["ruff", "check", "--exit-zero", "src"], "", 0),
        (&["eslint", "src"], "", 1),
        (&["eslint", "-o", "report.txt", "src"], "", 0),
        (&["ruff", "check", "src"], clean, 1),
        (&["ruff", "check", "--diff", "src"], "", 0),
        (&["swiftlint", "--fix"], "", 0),
    ];
    for (argv, stdout, code) in unknown {
        let (run, _) = skim_with(&[argv, &["--json"]].concat(), stdout, code);
        let shown = text(&run.stdout);
        assert!(!shown.contains(r#""errors":0"#), "{argv:?}: {shown}");
    }
}

/// The view of a run that passed has the findings of stdout. A warning on stderr is not a
/// part of it, because it shows on stderr.
#[test]
fn a_warning_on_stderr_shows_one_time_next_to_a_view() {
    let warning = "warning: cause-of-the-state-4711\n";
    let eslint: String = (1..=8)
        .map(|n| format!("  {n}:1  warning  Unexpected console statement  no-console\n"))
        .collect();
    let eslint = format!("\n/w/a.js\n{eslint}\n✖ 8 problems (0 errors, 8 warnings)\n\n");
    let hint = COMPRESSED.replace("exit 1", "exit 0");
    let ruff = &["ruff", "check", "--exit-zero", "src"];
    for (argv, raw, hint) in [(LINTERS[0].1, eslint, ""), (ruff, report("ruff_10"), &hint)] {
        let (run, _) = skim_with_stderr(argv, &raw, warning, 0);
        let start = format!("{} ", argv[0]);
        assert!(text(&run.stdout).starts_with(&start), "{argv:?}: a view");
        assert!(!text(&run.stdout).contains("4711"), "{argv:?}");
        assert_eq!(text(&run.stderr), format!("{hint}{warning}"), "{argv:?}");
    }
}

/// The JSON decoder gives real control characters. They show as text in each view.
#[test]
fn a_json_report_never_moves_the_cursor_or_starts_a_line() {
    let message = "x\u{1b}[2K\ry\nSECOND";
    let file = |n: usize| format!("a{n}\u{1b}[2K\r\nSECOND.ts");
    let eslint = |n: usize| {
        json!({"filePath": file(n), "errorCount": 1, "warningCount": 0, "messages": [
            {"ruleId": "semi", "severity": 2, "message": message, "line": 3, "column": 5}]})
    };
    let ruff = |n: usize| {
        json!({"code": "F401", "message": message, "filename": file(n),
               "location": {"row": 3, "column": 5}, "end_location": {"row": 3, "column": 9},
               "cell": null, "fix": null, "noqa_row": 3,
               "url": "https://docs.astral.sh/ruff/rules/unused-import"})
    };
    let swiftlint = |n: usize| {
        json!({"file": file(n), "line": 3, "character": 5, "rule_id": "semi",
               "severity": "Error", "type": "Semi", "reason": message})
    };
    for count in [1, 30] {
        let reports: [(&[&str], serde_json::Value, i32); 3] = [
            (
                &["eslint", "--format", "json", "src"],
                (0..count).map(eslint).collect(),
                1,
            ),
            (
                &["ruff", "check", "--output-format", "json"],
                (0..count).map(ruff).collect(),
                1,
            ),
            (
                &["swiftlint", "--reporter", "json"],
                (0..count).map(swiftlint).collect(),
                2,
            ),
        ];
        for (argv, report, code) in reports {
            // The indent of the report makes it longer than its view.
            let raw = serde_json::to_string_pretty(&report).expect("JSON");
            let (run, _) = skim_with(argv, &raw, code);
            let shown = text(&run.stdout);
            assert!(shown.starts_with(argv[0]), "{argv:?} {count}: {shown}");
            assert!(shown.contains("a0\\x1B[2K\\x0D\\x0ASECOND.ts"), "{shown}");
            assert!(shown.contains("x\\x1B[2K\\x0Dy ["), "{shown}");
            assert!(shown.contains("\n  SECOND"), "{shown}");
            assert!(
                !shown.contains(['\u{1b}', '\r']),
                "{argv:?} {count}: {shown}"
            );
            assert!(!shown.contains("\nSECOND"), "{argv:?} {count}: {shown}");
        }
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
