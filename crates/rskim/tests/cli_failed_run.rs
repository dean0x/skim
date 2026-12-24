//! A tool that ends with a failure never looks like a success through skim.
//!
//! Each parser gets a fake tool that fails (exit code 1, exit code 2, or a
//! signal) with four kinds of output: none, a text that no parser knows, one half
//! of a good report, and the full report of a GOOD run. The last one is the
//! hardest: every count in it says "success", and only the exit code and one
//! line on stderr say that the run failed.
#![cfg(unix)]

use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;
use tempfile::TempDir;
mod common;

/// The line that names the cause. skim must show it.
const CAUSE: &str = "cause-of-the-failure-4711";

/// How the fake tool ends: a line of shell, and the exit code that skim must
/// give (`None`: any code but 0).
const ENDS: &[(&str, Option<i32>)] = &[
    ("exit 1", Some(1)),
    ("exit 2", Some(2)),
    ("kill -9 $$", None),
];

/// A summary line of skim that reads as a success.
static SUCCESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\bOK\b|0 issues|pass: \d+ fail: 0|added: \d+ removed|total: 0|outdated 0|0 flagged",
    )
    .unwrap()
});

/// The words after `skim`, and the output of a good run.
type Case = (&'static [&'static str], Good);

enum Good {
    /// A file in `tests/fixtures/cmd`.
    File(&'static str),
    Text(&'static str),
}

impl Good {
    fn text(&self) -> String {
        match self {
            Self::Text(text) => (*text).to_string(),
            Self::File(name) => {
                let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cmd");
                std::fs::read_to_string(base.join(name)).unwrap()
            }
        }
    }
}

/// Run each case with each output and each end, and collect all faults.
fn check(cases: &[Case]) {
    let mut faults = Vec::new();
    for (argv, good) in cases {
        // One script for all runs of a tool: macOS checks each new program at
        // its first start, and that takes longer than the run.
        let dir = TempDir::new().unwrap();
        let script = format!(
            "#!/bin/sh\ncat '{dir}/fake.out'\ncat '{dir}/fake.err' >&2\n. '{dir}/fake.end'\n",
            dir = dir.path().display(),
        );
        common::write_stub_script(dir.path(), argv[0], &script);
        let good = good.text();
        let half: String = good.chars().take(good.chars().count() / 2).collect();
        let outputs = [
            ("no output", "", ""),
            ("unknown text", "some text\n", CAUSE),
            ("half a report", half.as_str(), CAUSE),
            ("good report", good.as_str(), CAUSE),
        ];
        for (kind, stdout, stderr) in outputs {
            for (end, want) in ENDS {
                if let Err(fault) = check_one(dir.path(), argv, [stdout, stderr, end], *want) {
                    faults.push(format!("{} | {kind} | {end}: {fault}", argv.join(" ")));
                }
            }
        }
    }
    assert!(
        faults.is_empty(),
        "{} faults:\n{}",
        faults.len(),
        faults.join("\n")
    );
}

fn check_one(
    dir: &Path,
    argv: &[&str],
    [stdout, stderr, end]: [&str; 3],
    want: Option<i32>,
) -> Result<(), String> {
    std::fs::write(dir.join("fake.out"), stdout).unwrap();
    std::fs::write(dir.join("fake.err"), stderr).unwrap();
    std::fs::write(dir.join("fake.end"), end).unwrap();

    let mut cmd = common::skim_sandboxed_std(dir, &common::skim_bin());
    cmd.args(argv)
        .env("PATH", common::stub_path(dir))
        // The token count of a debug build takes 20 times as long as the rest.
        .env("SKIM_DISABLE_ANALYTICS", "1")
        .current_dir(dir);
    let output = common::run_bounded(cmd);
    let shown = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    let code = output.status.code();
    let code_is_right = match want {
        Some(want) => code == Some(want),
        None => code != Some(0),
    };
    if !code_is_right {
        return Err(format!("exit code {code:?}"));
    }
    if !shown.contains(stderr) {
        return Err(format!("the cause is hidden: {}", short(&shown)));
    }
    if stderr.is_empty() && SUCCESS.is_match(&shown) {
        return Err(format!("reads as a success: {}", short(&shown)));
    }
    Ok(())
}

fn short(text: &str) -> String {
    text.chars()
        .take(160)
        .collect::<String>()
        .replace('\n', "\\n")
}

#[test]
fn a_failed_test_runner_never_looks_like_a_success() {
    use Good::{File, Text};
    check(&[
        (&["cargo", "test"], File("test/cargo_pass.json")),
        (
            &["cargo", "nextest", "run"],
            File("test/cargo_nextest_pass.txt"),
        ),
        (&["go", "test", "./..."], File("test/go_test_pass.json")),
        (&["pytest"], File("test/pytest_pass.txt")),
        (&["vitest", "run"], File("test/vitest_pass.json")),
        (&["jest"], File("test/vitest_pass.json")),
        (&["playwright", "test"], File("test/playwright_pass.json")),
        (&["cypress", "run"], File("test/cypress_pass.json")),
        (&["dotnet", "test"], File("test/dotnet_pass.txt")),
        (&["swift", "test"], File("test/swift_pass.txt")),
        (&["npm", "test"], File("test/vitest_pass.json")),
        (
            &["npm", "run", "lint"],
            Text("\n> a@1.0.0 lint\n> eslint .\n\n"),
        ),
    ]);
}

#[test]
fn a_failed_build_never_looks_like_a_success() {
    use Good::{File, Text};
    check(&[
        (&["cargo", "build"], File("build/cargo_build_ok.json")),
        (&["cargo", "check"], File("build/cargo_build_ok.json")),
        (&["cargo", "clippy"], File("build/cargo_build_ok.json")),
        (&["cargo", "clippy"], File("build/clippy_warnings.json")),
        (&["cargo", "fmt", "--check"], Text("")),
        (&["make"], File("build/make_success.txt")),
        (&["make"], File("build/make_nothing.txt")),
        (&["make"], File("build/make_warnings_only.txt")),
        (&["tsc"], Text("")),
        (
            &["gradle", "build"],
            Text("> Task :compileJava\n\nBUILD SUCCESSFUL in 2s\n3 actionable tasks: 3 executed\n"),
        ),
        (
            &["mvn", "package"],
            Text(
                "[INFO] Scanning for projects...\n[INFO] BUILD SUCCESS\n[INFO] Total time:  1.2 s\n",
            ),
        ),
    ]);
}

#[test]
fn a_failed_linter_never_looks_like_a_success() {
    use Good::{File, Text};
    check(&[
        (
            &["biome", "check"],
            Text("{\"summary\":{},\"diagnostics\":[],\"command\":\"check\"}"),
        ),
        (&["biome", "format"], File("lint/biome_format_pass.txt")),
        (
            &["black", "--check", "."],
            File("lint/black_check_pass.txt"),
        ),
        (&["dprint", "check"], Text("")),
        (&["dprint", "fmt"], File("lint/dprint_fmt_output.txt")),
        (&["eslint", "."], File("lint/eslint_pass.json")),
        (&["gofmt", "-l", "."], Text("")),
        (
            &["golangci-lint", "run"],
            Text("{\"Issues\":[],\"Report\":{}}"),
        ),
        (
            &["mypy", "."],
            Text("Success: no issues found in 1 source file\n"),
        ),
        (&["oxlint"], File("lint/oxlint_pass.json")),
        (
            &["prettier", "--check", "."],
            File("lint/prettier_check_pass.txt"),
        ),
        (
            &["prettier", "--write", "."],
            File("lint/prettier_write_output.txt"),
        ),
        (&["rubocop"], File("lint/rubocop_pass.json")),
        (&["ruff", "check"], Text("[]")),
        (&["ruff", "format"], File("lint/ruff_format_pass.txt")),
        (&["rustfmt", "--check", "a.rs"], Text("")),
        (&["swiftlint"], File("lint/swiftlint_pass.json")),
    ]);
}

#[test]
fn a_failed_package_tool_never_looks_like_a_success() {
    use Good::{File, Text};
    check(&[
        (&["cargo", "audit"], File("pkg/cargo_audit_clean.json")),
        (&["npm", "install"], File("pkg/npm_install.json")),
        (&["npm", "install"], File("pkg/npm_install_text.txt")),
        (&["npm", "audit"], File("pkg/npm_audit_clean.json")),
        (&["npm", "outdated"], Text("{}")),
        (
            &["npm", "ls"],
            Text("{\"name\":\"a\",\"dependencies\":{\"b\":{\"version\":\"1.0.0\"}}}"),
        ),
        (&["pip", "install", "x"], File("pkg/pip_install.txt")),
        (&["pip", "check"], File("pkg/pip_check_clean.txt")),
        (&["pip", "list"], Text("[]")),
        (&["pnpm", "install"], File("pkg/pnpm_install.txt")),
        (
            &["pnpm", "audit"],
            Text(
                "{\"advisories\":{},\"metadata\":{\"vulnerabilities\":{\"critical\":0,\"high\":0,\"moderate\":0,\"low\":0}}}",
            ),
        ),
        (&["pnpm", "outdated"], Text("{}")),
        (&["yarn", "install"], File("pkg/yarn_install.txt")),
        (
            &["yarn", "audit"],
            Text("yarn audit v1.22.19\n0 vulnerabilities found - Packages audited: 10\n"),
        ),
        (
            &["yarn", "outdated"],
            Text("yarn outdated v1.22.19\nDone in 0.50s.\n"),
        ),
    ]);
}

#[test]
fn a_failed_infra_tool_never_looks_like_a_success() {
    use Good::File;
    check(&[
        (
            &["docker", "build", "."],
            File("infra/docker_build_buildkit.txt"),
        ),
        (&["docker", "ps"], File("infra/docker_ps.json")),
        (
            &["terraform", "plan"],
            File("infra/terraform_plan_no_changes.txt"),
        ),
        (
            &["terraform", "apply"],
            File("infra/terraform_apply_ndjson.json"),
        ),
        (&["aws", "s3", "ls"], File("infra/aws_s3_ls.json")),
        (
            &["curl", "http://127.0.0.1/"],
            File("infra/curl_json_response.txt"),
        ),
        (
            &["wget", "http://127.0.0.1/"],
            File("infra/wget_download.txt"),
        ),
        (
            &["kubectl", "get", "pods"],
            File("infra/kubectl_get_pods.json"),
        ),
        (&["gh", "pr", "list"], File("infra/gh_pr_list.json")),
    ]);
}

#[test]
fn a_terraform_plan_with_changes_keeps_its_summary() {
    let dir = TempDir::new().unwrap();
    let plan = Good::File("infra/terraform_plan_text.txt").text();
    common::make_stub(dir.path(), "terraform", &plan, "", 2);
    let mut cmd = common::skim_sandboxed_std(dir.path(), &common::skim_bin());
    cmd.args(["terraform", "plan", "-detailed-exitcode"])
        .env("PATH", common::stub_path(dir.path()));
    let output = common::run_bounded(cmd);
    assert_eq!(output.status.code(), Some(2));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.starts_with("terraform plan +"), "{stdout}");
}

/// One run of skim over a fake tool: (exit code, stdout, stderr).
fn run_fake(argv: &[&str], stdout: &str, stderr: &str, end: &str) -> (Option<i32>, String, String) {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("fake.out"), stdout).unwrap();
    std::fs::write(dir.path().join("fake.err"), stderr).unwrap();
    let script = format!(
        "#!/bin/sh\ncat '{dir}/fake.out'\ncat '{dir}/fake.err' >&2\n{end}\n",
        dir = dir.path().display(),
    );
    common::write_stub_script(dir.path(), argv[0], &script);
    let mut cmd = common::skim_sandboxed_std(dir.path(), &common::skim_bin());
    cmd.args(argv)
        .env("PATH", common::stub_path(dir.path()))
        .env("SKIM_DISABLE_ANALYTICS", "1")
        .current_dir(dir.path());
    let output = common::run_bounded(cmd);
    (
        output.status.code(),
        String::from_utf8(output.stdout).unwrap(),
        String::from_utf8(output.stderr).unwrap(),
    )
}

/// All tests pass, but the run fails: the count of passed tests is not the answer.
#[test]
fn a_pytest_run_that_fails_without_a_failed_test_shows_its_own_text() {
    let good = Good::File("test/pytest_pass.txt").text();
    let limit = "FAIL Required test coverage of 90% not reached. Total coverage: 50.00%";
    let coverage = good.replace(
        "============================== 5 passed",
        &format!("{limit}\n============================== 5 passed"),
    );
    assert!(coverage.contains(limit));

    let (code, stdout, _) = run_fake(&["pytest"], &coverage, "", "exit 1");
    assert_eq!(code, Some(1));
    assert!(stdout.contains(limit), "{stdout}");
    assert!(!stdout.contains("pass: 5"), "{stdout}");

    let (code, stdout, _) = run_fake(&["pytest"], &good, "", "kill -9 $$");
    assert_eq!(code, Some(1));
    assert!(!stdout.contains("pass: 5"), "{stdout}");

    let (code, stdout, _) = run_fake(&["pytest"], &good, "", "exit 0");
    assert_eq!(code, Some(0));
    assert!(stdout.starts_with("pass: 5 fail: 0"), "{stdout}");
}

/// The first folder is up to date, the next one fails.
#[test]
fn make_counts_the_failure_after_a_folder_that_is_up_to_date() {
    let (code, stdout, stderr) = run_fake(
        &["make"],
        "make[1]: Nothing to be done for 'all'.\n",
        "make[1]: *** No rule to make target 'x.c', needed by 'x.o'.  Stop.\nmake: *** [b] Error 2\n",
        "exit 2",
    );
    assert_eq!(code, Some(2));
    let shown = format!("{stdout}{stderr}");
    assert!(shown.contains("No rule to make target 'x.c'"), "{shown}");
    assert!(!shown.contains("BUILD OK"), "{shown}");
}

#[test]
fn a_failed_cargo_build_shows_an_error_without_a_code_next_to_a_warning() {
    let message = |level: &str, text: &str| {
        format!(
            "{{\"reason\":\"compiler-message\",\"message\":{{\"rendered\":\"{level}: {text}\\n\",\
             \"level\":\"{level}\",\"message\":\"{text}\",\"code\":null,\"spans\":[],\"children\":[]}}}}\n"
        )
    };
    let warning = message("warning", "unused variable");
    let finished = "{\"reason\":\"build-finished\",\"success\":false}\n";

    // The compiler reports the error.
    let error = message("error", "linking with cc failed");
    let (code, stdout, _) = run_fake(
        &["cargo", "build"],
        &format!("{warning}{error}{finished}"),
        "error: could not compile `a` (bin \"a\") due to 1 previous error\n",
        "exit 101",
    );
    assert_eq!(code, Some(101));
    assert!(stdout.contains("errors: 1"), "{stdout}");
    assert!(stdout.contains("linking with cc failed"), "{stdout}");

    // Only cargo reports the error, on stderr.
    let cause = "error: failed to run custom build command for `b v0.1.0`";
    let (code, stdout, stderr) = run_fake(
        &["cargo", "build"],
        &format!("{warning}{finished}"),
        &format!("{cause}\n"),
        "exit 101",
    );
    assert_eq!(code, Some(101));
    let shown = format!("{stdout}{stderr}");
    assert!(shown.contains(cause), "{shown}");
    assert!(!shown.contains("BUILD OK"), "{shown}");
}

#[test]
fn a_failed_npm_script_shows_the_text_of_its_tool() {
    let cause = "Oops! Something went wrong! ESLint: 9.0.0";
    let dir = TempDir::new().unwrap();
    std::fs::write(
        dir.path().join("package.json"),
        "{\"scripts\":{\"lint\":\"eslint -f json .\"}}",
    )
    .unwrap();
    common::make_stub(dir.path(), "npm", "[]", &format!("{cause}\n"), 2);
    let mut cmd = common::skim_sandboxed_std(dir.path(), &common::skim_bin());
    cmd.args(["npm", "run", "lint"])
        .env("PATH", common::stub_path(dir.path()))
        .current_dir(dir.path());
    let output = common::run_bounded(cmd);
    let shown = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.status.code(), Some(2));
    assert!(shown.contains(cause), "{shown}");
    assert!(!shown.contains("OK 0 issues"), "{shown}");
}
