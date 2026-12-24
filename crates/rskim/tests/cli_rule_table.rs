//! Compare the command a tool receives on each surface with the typed command.
#![cfg(unix)]

mod common;

use regex::Regex;
use serde_json::json;
use std::fs;
use std::io::{Seek, Write};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

struct Row<'a> {
    prefix: Vec<&'a str>,
    required: Vec<&'a str>,
}

fn rows() -> Vec<Row<'static>> {
    let source = include_str!("../src/cmd/rewrite/rules.rs");
    let source = source.split("#[cfg(test)]\nmod ").next().unwrap();
    let blocks = Regex::new(r"(?ms)^    RewriteRule \{(.*?)^    \},").unwrap();
    let fields = Regex::new(r"(?m)^\s*(prefix|require_flag):\s*&\[([^\]]*)\]").unwrap();
    let words = Regex::new(r#""([^"]*)""#).unwrap();
    let rows: Vec<_> = blocks
        .captures_iter(source)
        .map(|block| {
            let field = |name| {
                let value = fields
                    .captures_iter(block.get(1).unwrap().as_str())
                    .find(|capture| capture.get(1).unwrap().as_str() == name)
                    .unwrap();
                words
                    .captures_iter(value.get(2).unwrap().as_str())
                    .map(|word| word.get(1).unwrap().as_str())
                    .collect()
            };
            Row {
                prefix: field("prefix"),
                required: field("require_flag"),
            }
        })
        .collect();
    assert_eq!(
        rows.len(),
        source
            .lines()
            .filter(|line| line.trim_start().starts_with("prefix:"))
            .count(),
        "test each table row"
    );
    rows
}

impl<'a> Row<'a> {
    fn command(&self) -> Vec<&'a str> {
        let mut words = self.prefix.clone();
        match self.prefix.as_slice() {
            ["aws"] => return vec!["aws", "s3", "ls"],
            ["env"] => return vec!["env"],
            ["biome"] | ["npx", "biome"] => {
                words.extend(["ci", "./sample.txt"]);
                return words;
            }
            ["gofmt"] => words.push("-s"),
            _ => {}
        }
        if let Some(flag) = self.required.first() {
            words.extend([*flag, "sample"]);
        } else if words == ["git", "commit"] {
            words.extend(["-m", "sample"]);
        } else {
            words.push("./sample.txt");
        }
        words
    }
}

const STDERR_TEXT: &str = "tool wrote only to stderr";

const RECORDER: &str = r#"
{ printf '%s' "${0##*/}"; for arg in "$@"; do printf '\037%s' "$arg"; done; printf '\n'; } >> "$TABLE_RECORD"
if [ -n "$TABLE_STDERR" ]; then printf '%s\n' "$TABLE_STDERR" >&2; fi
"#;

struct Rig {
    root: TempDir,
    project: PathBuf,
    bin: PathBuf,
    local: PathBuf,
    wrappers: PathBuf,
    record: PathBuf,
    stderr: &'static str,
}

impl Rig {
    fn new(stderr: &'static str) -> Self {
        let root = TempDir::new().unwrap();
        let project = root.path().join("project");
        let local = project.join("node_modules/.bin");
        let bin = root.path().join("bin");
        let wrappers = root.path().join("wrappers");
        let record = root.path().join("record");
        for dir in [&local, &bin, &wrappers, &root.path().join("home")] {
            fs::create_dir_all(dir).unwrap();
        }
        fs::create_dir(project.join(".git")).unwrap();
        Self {
            root,
            project,
            bin,
            local,
            wrappers,
            record,
            stderr,
        }
    }

    fn install(&self, name: &str) {
        let (dir, name) = name
            .strip_prefix("./")
            .map_or((&self.bin, name), |name| (&self.project, name));
        common::write_stub_script(dir, name, &format!("#!/bin/sh\n{RECORDER}exit 0\n"));
    }

    fn install_row(&self, row: &Row<'_>) {
        self.install(row.prefix[0]);
        if let ["npx", tool, ..] = row.prefix.as_slice() {
            self.install(tool);
            common::write_stub_script(&self.local, tool, &format!("#!/bin/sh\n{RECORDER}exit 0\n"));
        }
    }

    fn command(&self, program: &Path, words: &[&str]) -> Command {
        let mut cmd = common::skim_sandboxed_std(&self.root.path().join("home"), program);
        cmd.args(words)
            .current_dir(&self.project)
            .env("PATH", &self.bin)
            .env("TABLE_RECORD", &self.record)
            .env("TABLE_STDERR", self.stderr);
        cmd
    }

    fn hook(&self, words: &[&str]) -> Option<String> {
        let out = self.before_run("claude-code", &words.join(" "));
        if out.stdout.is_empty() {
            return None;
        }
        let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        Some(
            value["hookSpecificOutput"]["updatedInput"]["command"]
                .as_str()
                .unwrap()
                .to_owned(),
        )
    }

    fn before_run(&self, agent: &str, command: &str) -> Output {
        let input = json!({
            "hook_event_name": "PreToolUse",
            "permission_mode": "default",
            "tool_name": if agent == "gemini" { "shell" } else { "Bash" },
            "tool_input": {"command": command},
            "command": command,
            "cwd": self.project,
            "session_id": "rule-table",
        });
        let mut file = tempfile::tempfile_in(self.root.path()).unwrap();
        write!(file, "{input}").unwrap();
        file.rewind().unwrap();
        let mut cmd = self.command(
            &common::skim_bin(),
            &["rewrite", "--hook", "--agent", agent],
        );
        cmd.stdin(file);
        let out = common::run_bounded_with_stdin(cmd, common::RUN_TIMEOUT);
        assert!(
            out.status.success() && out.stderr.is_empty(),
            "{agent} {command}: {out:?}"
        );
        out
    }

    fn run(&self, program: &Path, words: &[&str]) -> (Vec<Vec<String>>, Output) {
        fs::write(&self.record, "").unwrap();
        let out = common::run_bounded(self.command(program, words));
        let calls = fs::read_to_string(&self.record)
            .unwrap()
            .lines()
            .map(|line| line.split('\u{1f}').map(str::to_owned).collect())
            .collect();
        (calls, out)
    }

    fn raw(&self, words: &[&str]) -> (Vec<Vec<String>>, Output) {
        self.run(Path::new(words[0]), &words[1..])
    }
}

/// Output flags may change the representation, not the requested operation.
fn output_flags(command: &[&str]) -> &'static [&'static [&'static str]] {
    match command {
        ["aws", ..] | ["mypy", ..] => &[&["--output", "json"]],
        ["biome", ..] => &[&["--reporter=json"]],
        ["cargo", "build" | "check" | "clippy", ..] => &[&["--message-format=json"]],
        ["cypress", ..] | ["swiftlint", ..] => &[&["--reporter", "json"]],
        ["docker", "images" | "ps", ..] | ["eslint" | "rubocop", ..] => &[&["--format", "json"]],
        ["dotnet", "test", ..] => &[&["--logger", "trx"]],
        ["dprint", ..] => &[&["--list-different"]],
        ["gh", "issue", "list", ..] => &[&["--json", "number,title,state,labels"]],
        ["gh", "issue", "view", ..] => &[&[
            "--json",
            "number,title,state,body,labels,assignees,author,milestone,comments",
        ]],
        ["gh", "pr", "list", ..] => &[&["--json", "number,title,state,author"]],
        ["gh", "pr", "view", ..] => &[&[
            "--json",
            "number,title,state,body,labels,assignees,author,headRefName,baseRefName,additions,deletions,changedFiles,comments,isDraft,mergeable,statusCheckRollup",
        ]],
        ["gh", "release", "view", ..] => &[&[
            "--json",
            "tagName,name,body,isDraft,isPrerelease,publishedAt,assets,author",
        ]],
        ["gh", "run", "list", ..] => &[&[
            "--json",
            "databaseId,displayTitle,status,conclusion,workflowName,headBranch,event,startedAt,updatedAt",
        ]],
        ["gh", "run", "view", ..] => &[&["--json", "name,status,conclusion,event,jobs,databaseId"]],
        ["git", "diff" | "show", ..] => &[&["--no-color"]],
        ["git", "log", ..] => &[&["--format=%h %s (%cr) <%an>%x00%<(2,trunc)%b%x00"]],
        ["git", "push", ..] => &[&["--porcelain"]],
        ["go", "test", ..] => &[&["-json"]],
        ["golangci-lint", ..] => &[&["--out-format", "json"]],
        ["jest", ..] => &[&["--json"]],
        ["kubectl", "get", ..] => &[&["-o", "json"]],
        ["oxlint", ..] => &[&["--format=json"]],
        ["playwright", ..] => &[&["--reporter=json"]],
        ["pytest", ..] => &[&["--tb=short"], &["-q"]],
        ["ruff", ..] => &[&["--output-format", "json"]],
        ["sqlite3", ..] => &[&["-header"], &["-separator", "|"]],
        ["tree", ..] => &[&["--charset=ascii"]],
        _ => &[],
    }
}

fn matches_with_flags(typed: &[&str], actual: &[&str]) -> bool {
    let mut remaining = actual;
    let mut used = vec![false; output_flags(typed).len()];
    for expected in typed.iter().copied().map(Some).chain([None]) {
        while remaining.first().copied() != expected {
            let Some((index, flags)) = output_flags(typed)
                .iter()
                .enumerate()
                .find(|(index, flags)| !used[*index] && remaining.starts_with(flags))
            else {
                return false;
            };
            used[index] = true;
            remaining = &remaining[flags.len()..];
        }
        if expected.is_some() {
            remaining = &remaining[1..];
        }
    }
    true
}

fn exact_call(typed: &[&str], calls: &[Vec<String>]) -> bool {
    let mut typed = typed.to_vec();
    typed[0] = typed[0].strip_prefix("./").unwrap_or(typed[0]);
    let args = |index: usize| calls[index].iter().map(String::as_str).collect::<Vec<_>>();
    if typed.starts_with(&["git", "status"]) && calls.len() == 2 {
        let mut query = vec!["git", "status", "--porcelain=v2", "--branch"];
        query.extend(&typed[2..]);
        return args(0) == typed && args(1) == query;
    }
    if calls.len() != 1 {
        return false;
    }
    let actual = args(0);
    if let (["npx", tool, tail @ ..], ["npx", "--no-install", actual_tool, actual_tail @ ..]) =
        (typed.as_slice(), actual.as_slice())
    {
        let tool_command = [*tool]
            .into_iter()
            .chain(tail.iter().copied())
            .collect::<Vec<_>>();
        let actual_command = [*actual_tool]
            .into_iter()
            .chain(actual_tail.iter().copied())
            .collect::<Vec<_>>();
        return matches_with_flags(&tool_command, &actual_command);
    }
    matches_with_flags(&typed, &actual)
}

/// The `env` handler reads and redacts output from `printenv`.
fn existing_program_route(typed: &[&str], calls: &[Vec<String>]) -> bool {
    matches!((typed, calls), (["env"], [call]) if call == &["printenv"])
}

/// These names have no explicit skim command or installed wrapper. The hook
/// must either preserve the whole command or leave the original tool to run.
fn hook_only(program: &str) -> bool {
    matches!(
        program,
        "npx" | "python" | "python3" | "bundle" | "pip3" | "gmake"
    )
}

#[test]
fn rule_table_preserves_program_and_arguments() {
    verify_commands(&rows(), &[], "");
}

#[test]
fn cargo_fmt_stays_as_typed() {
    let rig = Rig::new("");
    rig.install("cargo");
    rig.install("rustfmt");
    let failures: Vec<_> = [
        "cargo fmt",
        "cargo fmt --check",
        "cargo fmt --check -p x",
        "cargo fmt --all --check",
        "cargo fmt -- --check",
    ]
    .into_iter()
    .filter_map(|command| {
        rig.hook(&command.split_ascii_whitespace().collect::<Vec<_>>())
            .map(|answer| format!("FAIL {command}: {answer}"))
    })
    .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
    assert_eq!(
        rig.hook(&["rustfmt", "--check", "a.rs"]).as_deref(),
        Some("skim rustfmt --check a.rs")
    );
}

#[test]
fn package_and_lint_subcommands_stay_as_typed() {
    let rows: Vec<_> = rows()
        .into_iter()
        .filter(|row| {
            matches!(
                row.prefix.as_slice(),
                ["npm", "ci" | "i" | "t" | "run-script" | "list"]
                    | ["pnpm", "i"]
                    | ["yarn", "add" | "remove" | "i"]
                    | ["biome", "lint"]
                    | ["gofmt", "-l"]
            )
        })
        .collect();
    verify_commands(
        &rows,
        &[
            &["npm", "i", "sample"],
            &["npm", "ci"],
            &["pnpm", "i"],
            &["yarn", "add", "sample"],
            &["yarn", "remove", "sample"],
            &["yarn", "i"],
            &["golangci-lint", "fmt"],
            &["golangci-lint", "cache", "clean"],
            &["ruff", "clean"],
            &["biome", "init"],
            &["biome", "migrate"],
            &["dprint", "init"],
            &["dprint", "config", "update"],
            &["gofmt", "-l", "-w", "main.go"],
        ],
        "",
    );
}

#[test]
fn lint_subcommands_after_flags_stay_as_typed() {
    verify_commands(
        &[],
        &[
            &["ruff", "--config", "r.toml", "clean"],
            &["ruff", "--config", "r.toml", "check"],
            &["ruff", "check", "--config", "r.toml", "clean"],
            &["golangci-lint", "run", "-v", "fmt"],
            &["golangci-lint", "-v", "fmt"],
            &["golangci-lint", "-v", "run"],
            &["dprint", "--config", "d.json", "fmt"],
            &["dprint", "--config", "d.json", "check"],
            &["biome", "--colors=off", "init"],
            &["biome", "--colors=off", "lint"],
        ],
        "",
    );
}

#[test]
fn hook_requires_an_explicit_parsed_lint_subcommand() {
    let rig = Rig::new("");
    for row in rows() {
        rig.install_row(&row);
    }
    let mut failures = Vec::new();
    for (accept, command) in [
        (false, "ruff ."),
        (false, "ruff --verbose ."),
        (false, "ruff format ."),
        (false, "golangci-lint ./..."),
        (false, "golangci-lint run --output.json.path=stdout"),
        (false, "golangci-lint run --output.tab.path stdout ./..."),
        (false, "biome src"),
        (false, "npx biome src"),
        (false, "dprint"),
        (false, "dprint src"),
        (true, "ruff check ."),
        (true, "ruff format --check ."),
        (true, "golangci-lint run ./..."),
        (true, "biome check src"),
        (true, "biome lint src"),
        (true, "biome format src"),
        (true, "biome ci src"),
        (true, "npx biome ci src"),
        (true, "dprint check src"),
    ] {
        let answer = rig.hook(&command.split_ascii_whitespace().collect::<Vec<_>>());
        if answer.is_some() != accept {
            failures.push(format!("FAIL {command}: {answer:?}"));
        }
    }
    let (calls, output) = rig.run(&common::skim_bin(), &["ruff", "."]);
    assert!(output.status.success());
    assert!(
        matches!(calls.as_slice(), [call] if call.starts_with(&["ruff".into(), "check".into(), ".".into()]))
    );
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn hook_leaves_lint_subcommands_without_a_parser_as_typed() {
    let rig = Rig::new("");
    for (tool, flag, subcommand) in [
        ("biome", "--colors=off", "clean"),
        ("golangci-lint", "-v", "migrate"),
        ("dprint", "--verbose", "upgrade"),
        ("ruff", "--verbose", "rule"),
    ] {
        rig.install(tool);
        for words in [vec![tool, subcommand], vec![tool, flag, subcommand]] {
            assert_eq!(rig.hook(&words), None, "FAIL {words:?}");
        }
    }
}

#[test]
fn bare_wrapper_runs_the_typed_tool_and_never_shows_skim_help() {
    let rig = Rig::new("");
    let skim = common::skim_bin();
    let source = include_str!("../src/cmd/registry.rs");
    let names = Regex::new(r#"(?m)^    "([a-z0-9-]+)","#).unwrap();
    let registry_list = |name| {
        let list = source
            .split_once(name)
            .unwrap()
            .1
            .split_once("];\n")
            .unwrap()
            .0;
        names
            .captures_iter(list)
            .map(|capture| capture.get(1).unwrap().as_str())
            .collect::<Vec<_>>()
    };
    let known = registry_list("const KNOWN_SUBCOMMANDS:");
    let meta = registry_list("const META_SUBCOMMANDS:");
    assert!(known.len() > meta.len());
    assert!(known.contains(&"yarn"));
    let report_tools: Vec<_> = include_str!("../src/cmd/dispatch.rs")
        .split_once("const BARE_REPORT_TOOLS:")
        .and_then(|(_, rest)| rest.split_once("];"))
        .expect("the list of report tools must exist")
        .0
        .split('"')
        .skip(1)
        .step_by(2)
        .collect();
    assert!(report_tools.contains(&"pytest") && report_tools.iter().all(|t| known.contains(t)));

    let mut failures = Vec::new();
    for tool in known.into_iter().filter(|tool| !meta.contains(tool)) {
        let link = rig.wrappers.join(tool);
        symlink(&skim, &link).unwrap();
        if matches!(tool, "env" | "printenv") {
            common::write_stub_script(
                &rig.bin,
                "printenv",
                &format!("#!/bin/sh\n{RECORDER}printf 'GITHUB_TOKEN=fixture-only\\n'\n"),
            );
            let (calls, out) = rig.run(&link, &[]);
            assert_eq!(calls, [["printenv"]]);
            assert!(out.status.success() && !out.stdout.starts_with(b"skim "));
            assert!(!String::from_utf8_lossy(&out.stdout).contains("fixture-only"));
            continue;
        }
        common::write_stub_script(
            &rig.bin,
            tool,
            &format!("#!/bin/sh\n{RECORDER}printf 'sample\\n'\nexit 23\n"),
        );
        let (calls, out) = rig.run(&link, &[]);
        if report_tools.contains(&tool) {
            let one_run = matches!(calls.as_slice(), [call]
                if call[0] == tool && call[1..].iter().all(|arg| arg.starts_with('-') || arg == "json"));
            if !one_run || out.stdout.starts_with(b"skim ") {
                failures.push(format!("FAIL bare {tool}: {calls:?}, {out:?}"));
            }
            continue;
        }
        if calls != [[tool]] || out.status.code() != Some(23) || out.stdout != b"sample\n" {
            failures.push(format!("FAIL bare {tool}: {calls:?}, {out:?}"));
        }
    }
    let (calls, out) = rig.run(&skim, &["yarn"]);
    assert!(calls.is_empty() && out.status.success() && out.stdout.starts_with(b"skim yarn"));
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn formatters_run_the_typed_mode_and_output_flags_stay_before_the_separator() {
    verify_commands(
        &[],
        &[
            &["gofmt", "a.go"],
            &["gofmt", "-s", "a.go"],
            &["gofmt", "-r", "a -> b", "a.go"],
            &["rustfmt", "a.rs"],
            &["rustfmt", "--edition", "2021", "a.rs"],
            &["rustfmt", "--emit", "stdout", "a.rs"],
            &["prettier", "a.js"],
            &["prettier", "--single-quote", "a.js"],
            &["prettier", "--config", "c.json", "a.js"],
            &["black", "a.py"],
            &["black", "--line-length", "100", "a.py"],
            &["ruff", "format", "a.py"],
            &["biome", "format", "a.js"],
            &["ruff", "generate-shell-completion", "zsh"],
            &["dprint", "lsp"],
        ],
        "",
    );
    let rig = Rig::new("");
    let skim = common::skim_bin();
    for tool in ["ruff", "biome", "oxlint", "golangci-lint"] {
        rig.install(tool);
        let subcommand = if tool == "golangci-lint" {
            "run"
        } else {
            "check"
        };
        let (calls, _) = rig.run(&skim, &[tool, subcommand, "--", "src"]);
        assert!(
            matches!(calls.as_slice(), [call] if call.ends_with(&["--".into(), "src".into()])),
            "{tool}: {calls:?}"
        );
    }
}

#[test]
fn bare_wrapper_keeps_the_view_of_a_report() {
    let rig = Rig::new("");
    let skim = common::skim_bin();
    let passed = "tests/a.py::test_a PASSED\n".repeat(40) + "==== 40 passed in 0.10s ====\n";
    let compiled = "cc -c a.c\n".repeat(40);
    for (tool, text, view) in [
        ("pytest", passed, "pass: 40"),
        ("make", compiled, "errors: 0"),
    ] {
        std::fs::write(rig.bin.join("report.txt"), &text).unwrap();
        common::write_stub_script(
            &rig.bin,
            tool,
            "#!/bin/sh\n/bin/cat \"${0%/*}/report.txt\"\n",
        );
        let link = rig.wrappers.join(tool);
        symlink(&skim, &link).unwrap();
        let (_, out) = rig.run(&link, &[]);
        let shown = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{tool}: {out:?}");
        assert!(
            shown.contains(view) && shown.len() < text.len(),
            "a bare {tool} wrapper must keep its view: {shown}"
        );
    }
}

#[test]
fn failed_lint_tools_keep_status_and_diagnostics() {
    let rig = Rig::new("");
    let skim = common::skim_bin();
    let cases = [
        ("biome", "check", "unrecognized diagnostic"),
        ("black", "--check", "unrecognized diagnostic"),
        ("dprint", "check", "unrecognized diagnostic"),
        ("eslint", "", "unrecognized diagnostic"),
        ("gofmt", "-l", "unrecognized diagnostic"),
        ("golangci-lint", "run", "unrecognized diagnostic"),
        ("mypy", "", "unrecognized diagnostic"),
        ("oxlint", "", "unrecognized diagnostic"),
        ("prettier", "--check", "unrecognized diagnostic"),
        ("rubocop", "", "unrecognized diagnostic"),
        ("ruff", "check", "unrecognized diagnostic"),
        ("rustfmt", "--check", "Diff in unrecognized header"),
        ("swiftlint", "", "unrecognized diagnostic"),
    ];
    let lint_source = include_str!("../src/cmd/lint/mod.rs");
    let registry = lint_source.split_once("const KNOWN_LINTERS:").unwrap().1;
    let registry = registry.split_once("];\n").unwrap().0;
    let known: Vec<_> = registry
        .lines()
        .filter_map(|line| line.split('"').nth(1))
        .collect();
    assert_eq!(known, cases.map(|(tool, _, _)| tool));

    let mut failures = Vec::new();
    for (tool, mode, diagnostic) in
        cases
            .into_iter()
            .chain([("dprint", "fmt", "Formatted 3 files")])
    {
        common::write_stub_script(
            &rig.bin,
            tool,
            &format!(
                "#!/bin/sh\nprintf '%s\\n' '{diagnostic}' 'more diagnostic text from the tool'\nexit 1\n"
            ),
        );
        let mut words = vec![tool];
        words.extend(mode.split_ascii_whitespace());
        words.push("input");
        let (_, output) = rig.run(&skim, &words);
        let combined = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        if output.status.code() != Some(1)
            || combined.contains(" OK")
            || !combined.contains(diagnostic)
        {
            failures.push(format!("FAIL {tool} {mode}: {output:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn pytest_preserves_child_exit_codes() {
    let rig = Rig::new("");
    let skim = common::skim_bin();
    common::write_stub_script(
        &rig.bin,
        "pytest",
        "#!/bin/sh\nprintf 'pytest diagnostic\\n' >&2\nexit \"$1\"\n",
    );
    let mut failures = Vec::new();
    for (code, arg) in (1..=5).zip(["1", "2", "3", "4", "5"]) {
        let (_, output) = rig.run(&skim, &["pytest", arg]);
        if output.status.code() != Some(code) {
            failures.push(format!("FAIL pytest code {code}: {output:?}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn wrapper_skip_flags_preserve_tool_streams() {
    let rig = Rig::new(STDERR_TEXT);
    let skim = common::skim_bin();
    let cases: &[(&str, &[&str], &str)] = &[
        (
            "wget",
            &["-q", "-O f", "--quiet", "--debug", "-d"],
            "HTTP request sent, awaiting response... 200 OK\nSaving to: 'sample'\n'sample' saved [10/10]\n",
        ),
        (
            "docker",
            &["build --push", "build --load", "build --debug"],
            "Step 1/1 : FROM scratch\nSuccessfully built abc123\nSuccessfully tagged example:latest\n",
        ),
        (
            "terraform",
            &["apply -auto-approve", "apply -destroy"],
            "Apply complete! Resources: 1 added, 0 changed, 0 destroyed.\n",
        ),
        (
            "git",
            &["fetch --dry-run", "fetch -q", "fetch --quiet"],
            "From git.example.invalid:owner/repo\n * [new branch]      main -> origin/main\n",
        ),
    ];
    let mut failures = Vec::new();
    for &(tool, forms, stdout) in cases {
        let link = rig.wrappers.join(tool);
        symlink(&skim, &link).unwrap();
        common::write_stub_script(
            &rig.bin,
            tool,
            &format!("#!/bin/sh\n{RECORDER}printf '%s' \"$TABLE_STDOUT\"\n"),
        );
        for form in forms {
            let mut cmd = rig.command(&link, &form.split_ascii_whitespace().collect::<Vec<_>>());
            cmd.env("TABLE_STDOUT", stdout);
            let output = common::run_bounded(cmd);
            if !output.status.success()
                || output.stdout != stdout.as_bytes()
                || output.stderr != format!("{STDERR_TEXT}\n").as_bytes()
            {
                failures.push(format!("FAIL wrapper {tool} {form}: {output:?}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn rule_table_does_not_lose_stderr_only_output() {
    verify_commands(&rows(), &[], STDERR_TEXT);
}

fn verify_commands(rows: &[Row<'_>], extra: &[&[&str]], stderr: &'static str) {
    let rig = Rig::new(stderr);
    for row in rows {
        rig.install_row(row);
    }
    for command in extra {
        rig.install(command[0]);
    }
    // Cover the old spellings too. A wrong dispatch must hit a stub, not PATH.
    for tool in ["make", "pip", "pytest", "mypy", "printenv", "rustfmt"] {
        rig.install(tool);
    }
    let skim = common::skim_bin();
    let mut failures = Vec::new();
    let commands = rows
        .iter()
        .map(Row::command)
        .chain(extra.iter().map(|words| words.to_vec()));
    for typed in commands {
        let program = typed[0];
        let mut runs = Vec::new();
        let answer = rig.hook(&typed);
        if let Some(answer) = &answer {
            // The table samples contain only literal words (no shell syntax).
            let mut words = answer.split_ascii_whitespace();
            assert_eq!(words.next(), Some("skim"), "{typed:?}: {answer}");
            runs.push(("hook", rig.run(&skim, &words.collect::<Vec<_>>())));
        } else {
            runs.push(("hook", rig.raw(&typed)));
        }
        if !hook_only(program) {
            let name = program.strip_prefix("./").unwrap_or(program);
            let mut explicit = typed.clone();
            explicit[0] = name;
            runs.push(("explicit", rig.run(&skim, &explicit)));
            let link = rig.wrappers.join(name);
            if !link.exists() {
                symlink(&skim, &link).unwrap();
            }
            runs.push(("wrapper", rig.run(&link, &typed[1..])));
        }
        for (surface, (calls, out)) in runs {
            if !stderr.is_empty() {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let stderr_out = String::from_utf8_lossy(&out.stderr);
                let count = stdout.matches(stderr).count() + stderr_out.matches(stderr).count();
                if !out.status.success() || count != 1 {
                    failures.push(format!(
                        "FAIL {surface} {typed:?}: stderr count {count}; stdout {stdout:?}; stderr {stderr_out:?}; exit {:?}", out.status.code()
                    ));
                }
            } else if !out.status.success()
                || !(exact_call(&typed, &calls) || existing_program_route(&typed, &calls))
            {
                failures.push(format!(
                    "FAIL {surface} {typed:?}: {calls:?}, exit {:?}",
                    out.status.code()
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

const MUTATING_COMMANDS: &[&str] = &[
    "git commit -m sample",
    "git push",
    "git fetch",
    "git diff --output report",
    "git log --output=report",
    "cargo fmt",
    "black src",
    "ruff format src",
    "ruff clean",
    "dprint fmt",
    "dprint init",
    "dprint config update",
    "prettier --write src",
    "prettier -w src",
    "npx prettier --write src",
    "npx prettier -w src",
    "biome init",
    "biome migrate",
    "npx biome init",
    "npx biome migrate",
    "eslint --fix src",
    "eslint --init",
    "eslint -o report src",
    "eslint --output-file=report src",
    "npx eslint --fix src",
    "npx eslint --init",
    "npx eslint -o report src",
    "npx eslint --output-file=report src",
    "oxlint --fix src",
    "oxlint --fix-suggestions src",
    "oxlint --fix-dangerously src",
    "oxlint --init",
    "npx oxlint --fix src",
    "npx oxlint --fix-suggestions src",
    "npx oxlint --fix-dangerously src",
    "npx oxlint --init",
    "golangci-lint run --fix",
    "golangci-lint --fix",
    "golangci-lint fmt",
    "golangci-lint cache clean",
    "ruff check --fix src",
    "ruff check --fix-only src",
    "ruff check --add-noqa src",
    "ruff --fix src",
    "cargo clippy --fix",
    "cargo audit fix",
    "mypy --install-types",
    "gofmt -w main.go",
    "gofmt -l -w main.go",
    "gofmt -d main.go -w",
    "rubocop -x",
    "rubocop --fix-layout",
    "rubocop --auto-gen-config",
    "rubocop --regenerate-todo",
    "jest -u",
    "jest --updateSnapshot",
    "vitest -u run",
    "vitest run --update",
    "playwright test --update-snapshots",
    "playwright test -u",
    "find . -execdir echo sample",
    "find . -ok echo sample",
    "find . -okdir echo sample",
    "find . -fprint report",
    "find . -fprint0 report",
    "find . -fprintf report sample",
    "find . -fls report",
    "tree -o report",
    "terraform apply",
    "terraform plan -out plan",
    "terraform plan -out=plan",
    "docker build .",
    "wget example.invalid",
    "gh api route -X POST",
    "gh api route -XPOST",
    "gh api route --method POST",
    "gh api route --method=DELETE",
    "gh api route -f x=y",
    "gh api route -F x=y",
    "gh api route --field x=y",
    "gh api route --raw-field x=y",
    "gh api route --input file",
    "aws s3 cp a b",
    "aws ec2 run-instances",
    "aws s3 rm a",
    "aws iam create-user",
    "npm install x",
    "npm i x",
    "npm ci",
    "npm audit fix",
    "pnpm install",
    "pnpm i",
    "pnpm audit --fix",
    "yarn install",
    "yarn i",
    "yarn add x",
    "yarn remove x",
    "pip install x",
    "pip3 install x",
];

#[test]
fn hook_leaves_write_options_and_preserves_aws_reads() {
    let rig = Rig::new("");
    for row in rows() {
        rig.install_row(&row);
    }
    let mut failures = Vec::new();
    for command in [
        "git show --output f",
        "gofmt -l --w a.go",
        "gofmt -l --w=true a.go",
        "gofmt -d --w a.go",
        "gofmt --w a.go",
        "gh api -iXPOST route",
        "gh api -if x=y route",
        "gh api -iF x=y route",
        "aws s3api get-object-torrent f",
        "aws --region r s3api get-object f",
        "aws --unknown ec2 describe-instances",
        "npm audit --verbose fix",
        "cargo audit --verbose fix",
        "rubocop --auto-correct",
        "rubocop --init",
        "rubocop --out r.txt",
        "ruff check -o r.txt .",
        "eslint --suppress-all .",
        "jest --init",
    ] {
        if !rig.before_run("claude-code", command).stdout.is_empty() {
            failures.push(format!("FAIL changed {command}"));
        }
    }
    for launcher in ["", "npx "] {
        for subcommand in ["check", "lint", "format", "ci"] {
            for flag in ["--apply", "--apply-unsafe"] {
                let command = format!("{launcher}biome {subcommand} {flag} src");
                if !rig.before_run("claude-code", &command).stdout.is_empty() {
                    failures.push(format!("FAIL changed {command}"));
                }
            }
        }
    }
    for command in [
        "aws --region r ec2 describe-instances",
        "aws --profile p s3 ls",
        "aws --no-cli-pager --no-paginate --region=r ec2 describe-instances",
        "npm audit -- fix",
        "cargo audit -- fix",
    ] {
        if rig.before_run("claude-code", command).stdout.is_empty() {
            failures.push(format!("FAIL did not change {command}"));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Assert which commands the before-run hook leaves as typed and which it changes.
fn assert_hook_choice(as_typed: &[String], changed: &[&str]) {
    let rig = Rig::new("");
    for row in rows() {
        rig.install_row(&row);
    }
    let left_alone = |command: &str| rig.before_run("claude-code", command).stdout.is_empty();
    let failures: Vec<_> = as_typed
        .iter()
        .filter(|command| !left_alone(command))
        .map(|command| format!("FAIL changed {command}"))
        .chain(
            changed
                .iter()
                .filter(|command| left_alone(command))
                .map(|command| format!("FAIL did not change {command}")),
        )
        .collect();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn hook_leaves_curl_methods_data_and_file_output_as_typed() {
    let methods = [
        "-X DELETE",
        "-XDELETE",
        "-sX PUT",
        "--request POST",
        "--request=POST",
        "--req POST",
    ];
    let data = [
        "-d a=1",
        "-da=1",
        "-sd a=1",
        "--data a=1",
        "--data=a=1",
        "--data-ascii a=1",
        "--data-binary @f",
        "--data-raw a=1",
        "--data-urlencode a=1",
        "--json {}",
        "-F a=@f",
        "--form a=@f",
        "--form-string a=b",
        "-T f",
        "--upload-file f",
        "-Q NOOP",
        "--quote NOOP",
        "--mail-from a@example.com",
    ];
    let files = [
        "-o f",
        "-of",
        "-so f",
        "--output f",
        "--output-dir d",
        "-O",
        "-sO",
        "-OJ",
        "--remote-name",
        "--remote-name-all",
        "-D f",
        "--dump-header f",
        "-c f",
        "--cookie-jar f",
        "--etag-save f",
        "--hsts f",
        "--alt-svc f",
        "--libcurl f",
        "--stderr f",
        "--trace f",
        "--trace-ascii f",
        "-K f",
        "--config f",
    ];
    let commands: Vec<_> = methods
        .iter()
        .chain(&data)
        .chain(&files)
        .flat_map(|option| {
            [
                format!("curl {option} https://example.com/f"),
                format!("curl https://example.com/f {option}"),
            ]
        })
        .collect();
    assert_hook_choice(
        &commands,
        &[
            "curl https://example.com",
            "curl -s https://example.com",
            "curl -sSL https://example.com",
            "curl --silent --fail --location https://example.com",
            "curl -H Accept:text/plain https://example.com",
        ],
    );
}

#[test]
fn hook_leaves_aws_reads_that_write_a_file_as_typed() {
    let reads = [
        "s3api get-object --bucket b --key k",
        "s3api get-object --bucket=b --key=k",
        "s3api get-object-torrent --bucket b --key k",
        "iot-data get-thing-shadow --thing-name t",
        "glacier get-job-output --account-id - --vault-name v --job-id j",
        "apigateway get-export --rest-api-id r --stage-name s --export-type swagger",
        "kinesis-video-media get-media --stream-name s --start-selector StartSelectorType=NOW",
    ];
    let commands: Vec<_> = ["", "--region r ", "--no-cli-pager --profile=p "]
        .iter()
        .flat_map(|globals| {
            reads.iter().flat_map(move |read| {
                let (service, options) = read.split_once(" --").unwrap();
                [
                    format!("aws {globals}{read} out.bin"),
                    format!("aws {globals}{read} --no-verify-ssl out.bin"),
                    format!("aws {globals}{read} --debug out.bin"),
                    format!("aws {globals}{service} out.bin --{options}"),
                ]
            })
        })
        .collect();
    assert_hook_choice(
        &commands,
        &[
            "aws logs get-log-events --log-group-name g --limit=5",
            "aws iam get-user",
            "aws iam get-user --user-name u --no-verify-ssl",
            "aws ec2 describe-instances --instance-ids i-1 i-2",
        ],
    );
}

#[test]
fn hook_changes_a_formatter_only_with_a_typed_check_mode() {
    let commands = [
        "gofmt a.go",
        "gofmt -s a.go",
        "gofmt -w a.go",
        "rustfmt a.rs",
        "rustfmt --edition 2021 a.rs",
        "rustfmt --emit stdout a.rs",
        "prettier a.js",
        "prettier --single-quote a.js",
        "prettier --write a.js",
        "npx prettier a.js",
        "black a.py",
        "black --line-length 100 a.py",
        "ruff format a.py",
        "biome format --write a.js",
        "dprint fmt",
        "cargo fmt",
        "cargo fmt --check",
    ]
    .map(str::to_string);
    assert_hook_choice(
        &commands,
        &[
            "gofmt -l .",
            "gofmt -s -l .",
            "gofmt -d a.go",
            "rustfmt --check a.rs",
            "prettier --check a.js",
            "black --check a.py",
            "ruff format --check a.py",
            "biome format a.js",
            "dprint check",
        ],
    );
}

#[test]
fn mutating_commands_have_no_before_run_change() {
    let rig = Rig::new("");
    for row in rows() {
        rig.install_row(&row);
    }
    let biome_commands = ["", "npx "]
        .into_iter()
        .flat_map(|launcher| {
            ["check", "lint", "format"]
                .into_iter()
                .flat_map(move |subcommand| {
                    ["--fix", "--write"]
                        .into_iter()
                        .map(move |flag| format!("{launcher}biome {subcommand} {flag} src"))
                })
        })
        .collect::<Vec<_>>();
    let mut failures = Vec::new();
    for agent in ["claude-code", "cursor", "gemini", "copilot", "crush"] {
        for command in MUTATING_COMMANDS
            .iter()
            .copied()
            .chain(biome_commands.iter().map(String::as_str))
        {
            if !rig.before_run(agent, command).stdout.is_empty() {
                failures.push(format!("FAIL {agent} changed {command}"));
            }
        }
        for command in [
            "black --check src",
            "eslint .",
            "aws s3 ls",
            "gh api route",
            "gh api route -XGET",
            "eslint --fix-dry-run src",
        ] {
            if rig.before_run(agent, command).stdout.is_empty() != (agent != "claude-code") {
                failures.push(format!("FAIL {agent} gave the wrong answer for {command}"));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
