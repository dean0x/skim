//! The view notice comes BEFORE the view when stdout and stderr share one sink.
//!
//! An agent harness can join both streams in write order and show only the
//! start of a large output: Claude Code keeps the first 2 KB of a Bash output
//! of about 30 KB or more. A notice written after the view then falls in the
//! hidden tail, and the reader takes a transformed view for the raw file.
//!
//! Each test runs skim twice:
//! - once with fd 1 and fd 2 on the SAME file, which records the write order;
//! - once with the two streams captured apart.
//!
//! It then requires `joined == stderr + stdout` exactly. That one equality pins
//! three facts: the notice is first, the view after it is byte-identical to
//! the stdout of the plain run, and no second notice line was added.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use tempfile::TempDir;
mod common;

/// The 2 KB preview that Claude Code shows of a large Bash output.
const PREVIEW_BYTES: usize = 2048;

/// One invocation: arguments, extra environment and optional stdin bytes.
#[derive(Clone, Copy, Default)]
struct Call<'a> {
    args: &'a [&'a str],
    envs: &'a [(&'a str, &'a str)],
    stdin: Option<&'a [u8]>,
}

fn base_command(dir: &Path, call: Call<'_>) -> Command {
    let mut cmd = Command::new(common::skim_bin());
    common::search_repo::isolate_git(&mut cmd)
        .current_dir(dir)
        .args(call.args)
        .env("SKIM_DISABLE_ANALYTICS", "1")
        .env("NO_COLOR", "1")
        .env("SKIM_CACHE_DIR", dir.join(".skim-cache"))
        .env_remove("SKIM_REWRITTEN_FROM")
        .env_remove("SKIM_PASSTHROUGH")
        .env_remove("SKIM_DEBUG")
        .stdin(if call.stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    for (key, value) in call.envs {
        cmd.env(key, value);
    }
    cmd
}

/// Spawn `cmd`, feed it the stdin bytes of `call`, and wait.
fn finish(mut cmd: Command, call: Call<'_>) -> std::process::Output {
    let mut child = cmd.spawn().expect("spawn skim");
    if let Some(bytes) = call.stdin {
        let mut stdin = child.stdin.take().expect("piped stdin");
        stdin.write_all(bytes).expect("write stdin");
    }
    child.wait_with_output().expect("wait for skim")
}

/// The joined output, the stdout, the stderr and the exit code of one call.
struct Runs {
    joined: String,
    stdout: String,
    stderr: String,
    code: Option<i32>,
}

fn run_both_ways(dir: &Path, call: Call<'_>) -> Runs {
    let sink_path = dir.join(".joined-output");
    let sink = fs::File::create(&sink_path).expect("create joined sink");
    let mut joined_cmd = base_command(dir, call);
    joined_cmd
        .stdout(sink.try_clone().expect("clone sink"))
        .stderr(sink);
    let joined_code = finish(joined_cmd, call).status.code();
    let joined = fs::read_to_string(&sink_path).expect("read joined sink");
    fs::remove_file(&sink_path).expect("remove joined sink");

    let mut apart_cmd = base_command(dir, call);
    apart_cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let output = finish(apart_cmd, call);
    assert_eq!(
        joined_code,
        output.status.code(),
        "the sink must not change the exit code"
    );
    Runs {
        joined,
        stdout: String::from_utf8(output.stdout).expect("utf-8 stdout"),
        stderr: String::from_utf8(output.stderr).expect("utf-8 stderr"),
        code: output.status.code(),
    }
}

fn run_file_read(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Runs {
    let runs = run_both_ways(
        dir,
        Call {
            args,
            envs,
            stdin: None,
        },
    );
    assert_eq!(runs.code, Some(0), "file read failed: {:?}", runs.stderr);
    runs
}

/// The notice is the first line, the view follows unchanged, and the notice
/// is one line only.
fn assert_notice_first(runs: &Runs) {
    assert!(
        runs.stderr.starts_with("[skim] "),
        "expected a view notice on stderr, got: {:?}",
        runs.stderr
    );
    assert_eq!(
        runs.stderr.lines().count(),
        1,
        "expected exactly one notice line, got: {:?}",
        runs.stderr
    );
    assert!(
        runs.joined == format!("{}{}", runs.stderr, runs.stdout),
        "joined output is not notice-then-view.\nfirst 300 bytes of joined: {:?}\nstderr: {:?}",
        &runs.joined[..runs.joined.len().min(300)],
        runs.stderr
    );
    assert_first_line_in_preview(runs);
}

/// For a wrapped command: the first joined line holds `needle`, and the whole
/// stdout of the plain run follows it unchanged.
fn assert_line_first(runs: &Runs, needle: &str) {
    let first = runs.joined.lines().next().unwrap_or_default();
    assert!(
        first.contains(needle),
        "the first joined line must hold {needle:?}.\nfirst 300 bytes of joined: {:?}\nstderr: {:?}",
        &runs.joined[..runs.joined.len().min(300)],
        runs.stderr
    );
    assert!(
        runs.stderr.contains(needle),
        "the notice must be on stderr, got: {:?}",
        runs.stderr
    );
    assert!(
        !runs.stdout.contains(needle),
        "the notice must not move to stdout"
    );
    assert!(
        runs.joined[first.len()..].contains(runs.stdout.as_str()),
        "the stdout must follow the notice unchanged"
    );
    assert_first_line_in_preview(runs);
}

fn assert_first_line_in_preview(runs: &Runs) {
    let first_line_end = runs.joined.find('\n').expect("a first line");
    assert!(
        first_line_end < PREVIEW_BYTES,
        "the notice is not in the preview"
    );
}

/// Python with dense comments and annotations: pseudo strips enough of it to
/// keep the transformed view past the ADR-001 guard.
fn python_source(functions: usize) -> String {
    (0..functions)
        .map(|i| {
            format!(
                "def handler_{i}(alpha: int, beta: int, gamma: dict[str, list[int]]) -> int:\n    \
                 # internal note {i}: keep the running total small and the order stable\n    \
                 # second internal note {i}: this comment is noise for the reader\n    \
                 total: int = alpha * {i} + beta\n    \
                 return total\n\n"
            )
        })
        .collect()
}

/// Rust with bodies: the default structure view differs from the raw file.
fn rust_source(functions: usize) -> String {
    (0..functions)
        .map(|i| {
            format!(
                "/// Handler {i}.\npub fn handler_{i}(alpha: u64, beta: u64) -> u64 {{\n    \
                 let total = alpha.wrapping_mul({i}) + beta;\n    \
                 total.rotate_left(3)\n}}\n\n"
            )
        })
        .collect()
}

#[test]
fn hook_rewritten_cat_of_a_large_file_puts_the_notice_first() {
    let dir = TempDir::new().unwrap();
    let source = python_source(400);
    assert!(source.len() > 30_000, "fixture must model a large read");
    fs::write(dir.path().join("big.pyi"), source).unwrap();

    // The hook rewrites `cat big.pyi` to `skim big.pyi --mode=structure`.
    let runs = run_file_read(
        dir.path(),
        &["big.pyi", "--mode=structure"],
        &[("SKIM_REWRITTEN_FROM", "cat")],
    );
    assert!(
        runs.stdout.len() > 30_000,
        "the view must be large enough for a harness to cut it: {} bytes",
        runs.stdout.len()
    );
    assert!(runs.stderr.starts_with("[skim] transformed view (cat"));
    assert_notice_first(&runs);
}

#[test]
fn direct_read_over_the_default_bound_puts_the_notice_first() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("big.rs"), rust_source(900)).unwrap();

    let runs = run_file_read(dir.path(), &["big.rs"], &[]);
    assert!(
        runs.stderr.contains("29000-character output limit"),
        "expected the default bound notice, got: {:?}",
        runs.stderr
    );
    assert_notice_first(&runs);
}

#[test]
fn small_direct_read_keeps_one_notice_line_first() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("small.rs"), rust_source(12)).unwrap();

    let runs = run_file_read(dir.path(), &["small.rs"], &[]);
    assert_notice_first(&runs);
}

#[test]
fn symbol_read_puts_the_notice_first() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("lib.rs"), rust_source(50)).unwrap();

    let runs = run_file_read(dir.path(), &["lib.rs", "--symbol", "handler_7"], &[]);
    assert!(runs.stdout.contains("pub fn handler_7("));
    assert_notice_first(&runs);
}

#[test]
fn bounded_directory_run_puts_the_run_notice_first() {
    let dir = TempDir::new().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    for name in ["a.rs", "b.rs", "c.rs"] {
        fs::write(src.join(name), rust_source(300)).unwrap();
    }

    let runs = run_file_read(dir.path(), &["src"], &[]);
    assert!(
        runs.stderr.contains("covers the whole output of the run"),
        "expected the run notice, got: {:?}",
        runs.stderr
    );
    assert_notice_first(&runs);
}

#[test]
fn unbounded_file_list_puts_the_aggregate_notice_first() {
    let dir = TempDir::new().unwrap();
    for name in ["a.rs", "b.rs"] {
        fs::write(dir.path().join(name), rust_source(250)).unwrap();
    }

    // A typed mode has no default bound, so the aggregate notice path serves.
    let runs = run_file_read(dir.path(), &["a.rs", "b.rs", "--mode=structure"], &[]);
    assert!(
        runs.stdout.len() > 30_000,
        "the run must be large enough for a harness to cut it: {} bytes",
        runs.stdout.len()
    );
    assert_notice_first(&runs);
}

// ============================================================================
// Wrapped commands
// ============================================================================

/// Run Git by absolute path so a live rewrite hook cannot intercept the setup.
fn fixture_git(dir: &Path, args: &[&str]) {
    let mut cmd = Command::new("/usr/bin/git");
    let output = common::search_repo::isolate_git(&mut cmd)
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        // An old commit has the same relative date in both runs.
        .env("GIT_AUTHOR_DATE", "2020-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2020-01-01T00:00:00Z")
        .env_remove("SKIM_PASSTHROUGH")
        .output()
        .expect("/usr/bin/git must be available");
    assert!(output.status.success(), "git {args:?}: {:?}", output.stderr);
}

/// Seed a Git repo with one commit of `files`.
fn git_repo(dir: &Path, files: &[(&str, String)]) {
    fixture_git(dir, &["init", "-q", "-b", "main"]);
    for (name, text) in files {
        fs::write(dir.join(name), text).unwrap();
    }
    fs::write(dir.join(".gitignore"), ".skim-cache/\n.joined-output\n").unwrap();
    fixture_git(dir, &["add", "."]);
    fixture_git(
        dir,
        &[
            "commit",
            "-qm",
            "seed commit with a reasonably long subject line",
        ],
    );
}

/// The view of ESLint does not say that `--fix` can change the finding, so it has the hint.
#[cfg(unix)]
#[test]
fn expected_failure_puts_the_compressed_output_hint_first() {
    let dir = TempDir::new().unwrap();
    common::make_stub(
        dir.path(),
        "eslint",
        r#"[{"filePath":"/tmp/a.js","messages":[{"ruleId":"semi","severity":2,"message":"Missing semicolon.","line":1,"column":10}],"errorCount":1,"warningCount":0,"fixableErrorCount":1}]"#,
        "",
        1,
    );
    let path = common::stub_path(dir.path());
    let runs = run_both_ways(
        dir.path(),
        Call {
            args: &["eslint", "a.js"],
            envs: &[("PATH", path.as_str())],
            stdin: None,
        },
    );
    assert_eq!(runs.code, Some(1));
    assert_line_first(&runs, "compressed output (exit 1)");
}

#[cfg(unix)]
#[test]
fn build_diagnostics_marker_comes_first() {
    let dir = TempDir::new().unwrap();
    let tsc_stdout: String = (0..60)
        .map(|i| {
            format!(
                "src/api/client_{i}.ts({i},11): error TS2345: Argument of type 'string' is not \
                 assignable to parameter of type 'number'.\n"
            )
        })
        .collect();
    common::make_stub(dir.path(), "tsc", &tsc_stdout, "", 2);
    let path = common::stub_path(dir.path());
    let runs = run_both_ways(
        dir.path(),
        Call {
            args: &["tsc", "--noEmit"],
            envs: &[("PATH", path.as_str())],
            stdin: None,
        },
    );
    assert!(
        runs.stderr.contains("diagnostics summarised"),
        "the fixture must take the summary branch; stdout: {:?} stderr: {:?}",
        runs.stdout,
        runs.stderr
    );
    assert_line_first(&runs, "diagnostics summarised");
}

#[test]
fn pytest_failure_hint_comes_before_the_summary() {
    let dir = TempDir::new().unwrap();
    let fixture = include_bytes!("fixtures/cmd/test/pytest_fail.txt");
    let runs = run_both_ways(
        dir.path(),
        Call {
            args: &["pytest"],
            envs: &[],
            stdin: Some(fixture),
        },
    );
    assert!(runs.stdout.contains("--- failure context"));
    assert_line_first(&runs, "compressed output (exit 1)");
}

#[test]
fn go_test_failure_hint_comes_before_the_summary() {
    let dir = TempDir::new().unwrap();
    let fixture = include_bytes!("fixtures/cmd/test/go_test_fail.json");
    let runs = run_both_ways(
        dir.path(),
        Call {
            args: &["go", "test"],
            envs: &[],
            stdin: Some(fixture),
        },
    );
    assert_ne!(runs.code, Some(0));
    assert_line_first(&runs, "compressed output (exit");
}

#[test]
fn vitest_failure_hint_comes_before_the_summary() {
    let dir = TempDir::new().unwrap();
    let fixture = include_bytes!("fixtures/cmd/test/vitest_fail.json");
    let runs = run_both_ways(
        dir.path(),
        Call {
            args: &["vitest", "run"],
            envs: &[],
            stdin: Some(fixture),
        },
    );
    assert_ne!(runs.code, Some(0));
    assert_line_first(&runs, "compressed output (exit");
}

#[cfg(unix)]
#[test]
fn a_passed_test_view_shows_the_tool_warning_and_notice() {
    let (vitest, _, report) = common::vitest_run("pass");
    let go: String = (0..9)
        .map(|i| {
            format!(
                "{{\"Action\":\"output\",\"Package\":\"ex.com/a{i}\",\"Output\":\"ok  \\tex.com/a{i}\\t0.1s\\n\"}}\n\
                 {{\"Action\":\"pass\",\"Package\":\"ex.com/a{i}\",\"Test\":\"TestA\"}}\n\
                 {{\"Action\":\"pass\",\"Package\":\"ex.com/a{i}\",\"Elapsed\":0.1}}\n"
            )
        })
        .collect();
    let dir = TempDir::new().unwrap();
    let path = common::stub_path(dir.path());
    for (args, stdout, view) in [
        (["vitest", "run"], &vitest, "pass: 1 fail: 0"),
        (["go", "test"], &go, "pass: 9 fail: 0"),
    ] {
        let warning = "tool: warning: old\n";
        if args[0] == "vitest" {
            common::make_vitest_stub(dir.path(), stdout, warning, &report, 0);
        } else {
            common::make_stub(dir.path(), args[0], stdout, warning, 0);
        }
        let runs = run_both_ways(
            dir.path(),
            Call {
                args: &args,
                envs: &[("PATH", path.as_str())],
                stdin: None,
            },
        );
        assert_eq!(runs.code, Some(0), "{args:?}");
        assert!(runs.stdout.starts_with(view), "{args:?}: {}", runs.stdout);
        assert!(
            runs.stderr.starts_with(common::PASSED_VIEW_NOTICE),
            "{args:?}: {}",
            runs.stderr
        );
        let both = format!("{}{}", runs.stdout, runs.stderr);
        assert_eq!(both.matches(warning).count(), 1, "{args:?}: {both}");
        assert!(!both.contains("not shown"), "{args:?}: {both}");
    }
}

#[cfg(unix)]
#[test]
fn a_passed_run_shows_a_notice_only_when_the_view_saves_space() {
    let go = (1..=8)
        .map(|n| format!("=== RUN   TestCase{n}\n--- PASS: TestCase{n} (0.00s)\n"))
        .collect::<String>()
        + "PASS\nok  \texample.com/demo\t0.020s\n";
    let cargo_test = (1..=6)
        .map(|n| format!("test tests::case_{n} ... ok\n"))
        .collect::<String>()
        + "\ntest result: ok. 6 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
    let npm = (1..=24)
        .map(|n| format!("├── part-{n}@1.0.0\n"))
        .collect::<String>();
    let npm = format!("demo@1.0.0 /project\n{npm}└── ms@2.1.3\n\n");
    let gradle = "> Task :compileJava\n> Task :processResources\n> Task :classes\n> Task :jar\n\nBUILD SUCCESSFUL in 2s\n4 actionable tasks: 4 executed\n";
    let maven = "[INFO] Scanning for projects...\n[INFO] --------------------------------[ jar ]---------------------------------\n[INFO] Building demo 1.0-SNAPSHOT\n[INFO] --- maven-compiler-plugin:3.11.0:compile (default-compile) @ demo ---\n[INFO] Compiling 5 source files with javac [debug target 17] to target/classes\n[INFO] BUILD SUCCESS\n[INFO] Total time:  1.2 s\n";
    let cargo_steps = "   Compiling parser v0.1.0 (/project/parser)\n   Compiling loader v0.1.0 (/project/loader)\n   Compiling demo v0.1.0 (/project)\n    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.31s\n";
    let cargo_short = "    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.01s\n";
    let (vitest, _, _) = common::vitest_run("pass");
    let warnings: Vec<_> = (1..=10)
        .map(|n| {
            serde_json::json!({
                "filePath": format!("/project/src/file{n}.ts"),
                "messages": [{"ruleId":"semi", "severity":1, "message":"Missing semicolon.",
                               "line":2, "column":10, "fix":{"range":[42,42],"text":";"}}],
                "errorCount": 0, "warningCount": 1, "fixableWarningCount": 1
            })
        })
        .collect();
    let eslint = serde_json::to_string_pretty(&warnings).unwrap();
    let cases: &[(&[&str], &str, &str, &str)] = &[
        (
            &["pytest"],
            include_str!("fixtures/cmd/test/pytest_pass.txt"),
            "5 passed in 0.12s\n",
            "pass:",
        ),
        (
            &["go", "test", "-v"],
            &go,
            "ok  \texample.com/demo\t0.020s\n",
            "pass:",
        ),
        (
            &["swift", "test"],
            include_str!("fixtures/cmd/test/swift_pass.txt"),
            "Executed 1 test, with 0 failures\n",
            "pass:",
        ),
        (
            &["dotnet", "test"],
            include_str!("fixtures/cmd/test/dotnet_pass.txt"),
            "Passed! - Failed: 0, Passed: 1, Skipped: 0, Total: 1\n",
            "pass:",
        ),
        (
            &["cargo", "test"],
            &cargo_test,
            "test result: ok. 0 passed; 0 failed; 0 ignored\n",
            "pass:",
        ),
        (
            &["cargo", "build"],
            cargo_steps,
            cargo_short,
            "OK warnings:",
        ),
        (
            &["vitest", "run"],
            &vitest,
            "Tests  1 passed (1)\n",
            "pass:",
        ),
        (
            &["make"],
            include_str!("fixtures/cmd/build/make_success.txt"),
            "cc -o demo demo.c\n",
            "OK warnings:",
        ),
        (
            &["gradle", "build"],
            gradle,
            "BUILD SUCCESSFUL in 1s\n",
            "OK warnings:",
        ),
        (
            &["mvn", "package"],
            maven,
            "[INFO] BUILD SUCCESS\n",
            "OK warnings:",
        ),
        (
            &["npm", "ls"],
            &npm,
            "demo@1.0.0 /project\n└── ms@2.1.3\n",
            "npm list",
        ),
        (
            &["pip", "list", "--outdated", "--format=json"],
            include_str!("fixtures/cmd/pkg/pip_outdated.json"),
            "[]\n",
            "pip outdated",
        ),
        (
            &["pip", "install", "flask"],
            include_str!("fixtures/cmd/pkg/pip_install.txt"),
            "Successfully installed flask-3.0.0\n",
            "pip install",
        ),
        (
            &["eslint", "--format", "json", "src"],
            &eslint,
            "[]\n",
            "eslint 0 errors",
        ),
    ];
    for &(args, long, short, prefix) in cases {
        check_passed_view(args, long, short, prefix);
    }
}

#[cfg(unix)]
fn check_passed_view(args: &[&str], long: &str, short: &str, prefix: &str) {
    let dir = TempDir::new().unwrap();
    let path = common::stub_path(dir.path());
    let build = args == ["cargo", "build"];
    let reports = |text| if build { ("", text) } else { (text, "") };
    let stub = |text| {
        let (stdout, stderr) = reports(text);
        if build {
            fs::write(dir.path().join("cargo-progress"), stderr).unwrap();
            common::write_stub_script(
                dir.path(),
                "cargo",
                concat!(
                    "#!/bin/sh\ncase \"$*\" in *--message-format=json*)\n",
                    "  printf '%s\\n' '{\"reason\":\"build-finished\",\"success\":true}' ;;\nesac\n",
                    "cat \"${0%/*}/cargo-progress\" >&2\n",
                ),
            );
        } else {
            common::make_stub(dir.path(), args[0], stdout, stderr, 0);
        }
    };
    let run = |envs| {
        run_both_ways(
            dir.path(),
            Call {
                args,
                envs,
                stdin: None,
            },
        )
    };
    let envs = [("PATH", path.as_str())];
    stub(long);
    let view = run(&envs);
    assert_eq!(view.code, Some(0), "{args:?}");
    assert_eq!(
        view.stderr,
        common::PASSED_VIEW_NOTICE,
        "{args:?}: {}",
        view.stdout
    );
    assert!(view.stdout.starts_with(prefix), "{args:?}: {}", view.stdout);
    assert_notice_first(&view);
    assert!(view.joined.len() < long.len(), "{args:?}");

    let raw = run(&[envs[0], ("SKIM_PASSTHROUGH", "1")]);
    assert_eq!(
        (raw.code, raw.stdout.as_str(), raw.stderr.as_str()),
        (Some(0), reports(long).0, reports(long).1),
        "{args:?}"
    );
    stub(short);
    let raw = run_both_ways(
        dir.path(),
        Call {
            args,
            envs: &envs,
            stdin: None,
        },
    );
    assert_eq!(
        (raw.code, raw.stdout.as_str(), raw.stderr.as_str()),
        (Some(0), reports(short).0, reports(short).1),
        "{args:?}"
    );
}

#[cfg(unix)]
#[test]
fn views_with_each_fact_need_no_notice() {
    let cases: &[(&[&str], &str, &str)] = &[
        (
            &["aws", "ec2", "describe-regions"],
            "{\n  \"Regions\": [\n    {\"RegionName\": \"us-east-1\"}\n  ]\n}\n",
            "{\"Regions\":[{\"RegionName\":\"us-east-1\"}]}\n",
        ),
        (
            &["psql", "-c", "select item, stock from inventory"],
            "     item      | stock \n---------------+-------\n red supplies  |    10\n blue supplies |    12\n(2 rows)\n",
            "item\tstock\nred supplies\t10\nblue supplies\t12\n(2 rows)\n",
        ),
        (&["mypy", "src"], "", "mypy OK 0 issues\n"),
        (
            &["golangci-lint", "run"],
            r#"{"Issues":[],"Report":{"Linters":[]}}"#,
            "",
        ),
    ];
    for &(args, report, expected) in cases {
        let dir = TempDir::new().unwrap();
        common::make_stub(dir.path(), args[0], report, "", 0);
        let path = common::stub_path(dir.path());
        let runs = run_both_ways(
            dir.path(),
            Call {
                args,
                envs: &[("PATH", &path)],
                stdin: None,
            },
        );
        assert_eq!(
            (runs.code, runs.stdout.as_str(), runs.stderr.as_str()),
            (Some(0), expected, ""),
            "{args:?}"
        );
    }
}

/// Piped text of a passed run is the original: it shows if the view with the line is not
/// smaller, and a view that leaves a part of it out has the line.
#[test]
fn a_view_of_piped_text_is_smaller_and_names_the_full_text() {
    let go_pass = include_str!("fixtures/cmd/test/go_test_pass.json");
    let notes = (1..=6)
        .map(|n| {
            format!(
                "{{\"file\":\"x.py\",\"line\":{n},\"column\":2,\"message\":\"Revealed type is int\",\"hint\":null,\"code\":null,\"severity\":\"note\"}}\n"
            )
        })
        .collect::<String>();
    let note = notes.lines().next().unwrap().to_string() + "\n";
    let changed =
        "{\"summary\":{\"changed\":1,\"unchanged\":3},\"diagnostics\":[],\"command\":\"check\"}\n";
    let warning = "{\"diagnostics\":[{\"severity\":\"warning\",\"category\":\"lint/a\",\"location\":{\"file\":\"a\"}}]}\n";
    // `Some` is the start of the view, and `None` the text as it is.
    let cases: &[(&[&str], &str, Option<&str>)] = &[
        (&["go", "test"], go_pass, Some("pass: 2")),
        (
            &["go", "test"],
            "{\"Action\":\"pass\",\"Package\":\"p\",\"Test\":\"TestA\"}\n",
            None,
        ),
        (&["biome", "check"], changed, None),
        (&["biome"], warning, None),
        (
            &["mypy"],
            "Success: no issues found in 37 source files\n",
            None,
        ),
        (&["mypy"], &note, None),
        (&["mypy"], &notes, Some("mypy 0 errors, 6 notes")),
    ];
    for &(args, text, view) in cases {
        let dir = TempDir::new().unwrap();
        let runs = run_both_ways(
            dir.path(),
            Call {
                args,
                envs: &[],
                stdin: Some(text.as_bytes()),
            },
        );
        assert_eq!(runs.code, Some(0), "{args:?}");
        match view {
            Some(start) => {
                assert!(runs.stdout.starts_with(start), "{args:?}: {}", runs.stdout);
                assert_eq!(runs.stderr, common::PASSED_VIEW_NOTICE, "{args:?}");
                assert!(runs.stdout.len() + runs.stderr.len() < text.len());
            }
            None => assert_eq!(
                (runs.stdout.as_str(), runs.stderr.as_str()),
                (text, ""),
                "{args:?}"
            ),
        }
    }
}

/// Plain `go test` of the local folder prints `PASS` before the line of the package.
#[test]
fn a_short_local_go_run_prints_each_line_of_plain_go() {
    let events = r#"{"Action":"run","Package":"ex.com/p","Test":"TestA"}
{"Action":"output","Package":"ex.com/p","Test":"TestA","Output":"=== RUN   TestA\n"}
{"Action":"output","Package":"ex.com/p","Test":"TestA","Output":"--- PASS: TestA (0.00s)\n"}
{"Action":"pass","Package":"ex.com/p","Test":"TestA","Elapsed":0}
{"Action":"output","Package":"ex.com/p","Output":"PASS\n"}
{"Action":"output","Package":"ex.com/p","Output":"ok  \tex.com/p\t0.129s\n"}
{"Action":"pass","Package":"ex.com/p","Elapsed":0.129}
"#;
    for (args, expected) in [
        (&["go", "test"][..], "PASS\nok  \tex.com/p\t0.129s\n"),
        (&["go", "test", "./..."], "ok  \tex.com/p\t0.129s\n"),
    ] {
        let dir = TempDir::new().unwrap();
        common::make_stub(dir.path(), "go", events, "", 0);
        let path = common::stub_path(dir.path());
        let runs = run_both_ways(
            dir.path(),
            Call {
                args,
                envs: &[("PATH", &path)],
                stdin: None,
            },
        );
        assert_eq!(
            (runs.code, runs.stdout.as_str(), runs.stderr.as_str()),
            (Some(0), expected, ""),
            "{args:?}"
        );
    }
}

#[test]
fn git_log_json_marker_comes_before_the_envelope() {
    let dir = TempDir::new().unwrap();
    git_repo(dir.path(), &[("src.rs", rust_source(3))]);
    let runs = run_both_ways(
        dir.path(),
        Call {
            args: &["git", "log", "-n", "3", "--json"],
            envs: &[],
            stdin: None,
        },
    );
    assert_eq!(runs.code, Some(0));
    assert_line_first(&runs, "[skim] json view of 'git'");
}

#[test]
fn git_log_text_notice_comes_before_the_first_commit() {
    let dir = TempDir::new().unwrap();
    git_repo(dir.path(), &[]);
    fixture_git(
        dir.path(),
        &[
            "commit",
            "--allow-empty",
            "-qm",
            "first result",
            "-m",
            &"body text ".repeat(40),
        ],
    );
    let runs = run_both_ways(
        dir.path(),
        Call {
            args: &["git", "log"],
            ..Call::default()
        },
    );
    assert_eq!(runs.code, Some(0));
    assert!(runs.stdout.lines().next().unwrap().contains("first result"));
    assert!(runs.stderr.contains("commit bodies are hidden"));
    assert_notice_first(&runs);
}

#[test]
fn git_show_blob_view_marker_comes_before_the_view() {
    let dir = TempDir::new().unwrap();
    git_repo(dir.path(), &[("big.rs", rust_source(900))]);
    let runs = run_both_ways(
        dir.path(),
        Call {
            args: &["git", "show", "HEAD:big.rs", "--mode=structure"],
            envs: &[],
            stdin: None,
        },
    );
    assert_eq!(runs.code, Some(0));
    assert!(
        runs.stdout.len() > 30_000,
        "the view must be large: {}",
        runs.stdout.len()
    );
    assert_line_first(&runs, "[skim] structure view");
}

#[test]
fn git_patch_view_notice_comes_before_the_view() {
    let dir = TempDir::new().unwrap();
    let names: Vec<String> = (0..12).map(|i| format!("file_{i:02}.txt")).collect();
    let files: Vec<_> = names
        .iter()
        .map(|name| (name.as_str(), "old\n".into()))
        .collect();
    git_repo(dir.path(), &files);
    for name in &names {
        fs::write(dir.path().join(name), "new\n").unwrap();
    }
    for (tool, parts) in [
        (
            "show",
            "full commit hash, index lines and original hunk headers",
        ),
        ("diff", "index lines and original hunk headers"),
    ] {
        let runs = run_both_ways(
            dir.path(),
            Call {
                args: &["git", tool],
                envs: &[],
                stdin: None,
            },
        );
        assert_eq!(runs.code, Some(0));
        let notice =
            format!("[skim] git {tool}: {parts} are hidden — SKIM_PASSTHROUGH=1 for full output");
        assert_line_first(&runs, &notice);
        assert_eq!(runs.stderr.trim_end(), notice);
    }
}

#[test]
fn graph_cut_line_notice_comes_before_the_first_caller() {
    let dir = TempDir::new().unwrap();
    let source = format!(
        "fn target() {{}}\nfn caller() {{ target(); /* {} */ }}\n",
        "x".repeat(350)
    );
    git_repo(dir.path(), &[("src.rs", source)]);
    let runs = run_both_ways(
        dir.path(),
        Call {
            args: &["graph", "callers", "target"],
            ..Call::default()
        },
    );
    assert_eq!(runs.code, Some(0));
    assert!(runs.stdout.contains("src.rs:2: [caller]") && runs.stdout.contains("…[+"));
    assert_line_first(&runs, "skim graph: cut lines: skim FILE --mode full");
}

#[test]
fn search_cut_line_notice_comes_before_the_first_hit() {
    let dir = TempDir::new().unwrap();
    git_repo(
        dir.path(),
        &[(
            "src.rs",
            format!("fn run() {{ needle(); /* {} */ }}\n", "x".repeat(350)),
        )],
    );
    let runs = run_both_ways(
        dir.path(),
        Call {
            args: &["search", "--all", "needle"],
            ..Call::default()
        },
    );
    assert_eq!(runs.code, Some(0));
    assert!(
        runs.stdout.contains("src.rs:1:") && runs.stdout.contains("…[+"),
        "{:?}",
        runs.stdout
    );
    assert_line_first(&runs, "skim search: cut lines: skim FILE --mode full");
}

#[test]
fn search_notes_come_before_the_result() {
    let dir = TempDir::new().unwrap();
    git_repo(dir.path(), &[("big.rs", rust_source(900))]);
    let runs = run_both_ways(
        dir.path(),
        Call {
            args: &["search", "-c", "wrapping_mul"],
            envs: &[],
            stdin: None,
        },
    );
    assert_eq!(runs.code, Some(0));
    assert_line_first(&runs, "skim search: total:");
}

/// A stderr reader that is gone before skim starts must not cost the view:
/// the notice write is fallible, so the view still reaches stdout with exit 0.
#[test]
fn closed_stderr_does_not_lose_the_view() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("small.rs"), rust_source(12)).unwrap();
    let expected = run_file_read(dir.path(), &["small.rs"], &[]).stdout;

    let call = Call {
        args: &["small.rs"],
        envs: &[],
        stdin: None,
    };
    let mut cmd = base_command(dir.path(), call);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().expect("spawn skim");
    // Close the read end of the stderr pipe at once: the notice write then
    // meets a pipe with no reader.
    drop(child.stderr.take());
    let output = child.wait_with_output().expect("wait for skim");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(String::from_utf8(output.stdout).unwrap(), expected);
}
