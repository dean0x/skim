//! A tool that ends with a failure never looks like a success through skim, and
//! skim shows each cause.
//!
//! Each parser gets a fake tool that ends in many ways. Three groups:
//!
//! - A run that fails, and its report counts no failure: no output, a text that
//!   no parser knows, one half of a good report, or the full report of a GOOD
//!   run. The last one is the hardest: every count in it says "success", and only
//!   the exit code and one line say that the run failed.
//! - A run that fails, and its report counts a failure. A second cause stands
//!   next to it, and both must show.
//! - A run that ends with exit code 0. No text makes it a failure.
#![cfg(unix)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;
use tempfile::TempDir;
mod common;

/// The line that names the cause. It has no word such as `error`, so a parser
/// can not find it with a list of words.
const CAUSE: &str = "cause-of-the-failure-4711";

/// A line on stderr that does not tell why the run failed.
const WARNING: &str = "warning: old config key\n";

/// Three errors of rustc: two have one line in the summary, and one needs its whole
/// text.
const CARGO_MIXED: &str = "build/failed_run/cargo_mixed_errors.json";
/// Five lints that `-D warnings` makes errors.
const CLIPPY_DENY: &str = "build/failed_run/clippy_deny_warnings.json";
/// Two warnings of rustc in a run that passes.
const CARGO_WARNINGS: &str = "../plain_parity/cargo_warnings.json";
/// The text that cargo prints for the messages of [`CARGO_WARNINGS`].
const RENDERED_WARNINGS: &str = "\
warning: unused variable: `left_over`
 --> src/lib.rs:5:9
  |
5 |     let left_over = 1;
  |         ^^^^^^^^^ help: if this is intentional, prefix it with an underscore: `_left_over`
  |
  = note: `#[warn(unused_variables)]` (part of `#[warn(unused)]`) on by default

warning: function `helper` is never used
 --> src/lib.rs:1:4
  |
1 | fn helper() -> i32 { 3 }
  |    ^^^^^^
  |
  = note: `#[warn(dead_code)]` (part of `#[warn(unused)]`) on by default

";

/// The JSON of a tool that could not make its report.
const ERROR_REPORT: &str =
    "{\"error\":{\"code\":\"E1\",\"summary\":\"cause-of-the-failure-4711\",\"detail\":\"\"}}\n";

/// A good report of at most this size can be shorter than its summary. Then skim
/// shows the text of the tool.
const SHORT_REPORT: usize = 30;

/// A summary of skim that shows no failure. Each form is one full line, as skim
/// writes it. A loose `ok` or `0 failed` does not match, because the text of a
/// tool can hold these words.
static SUCCESS: LazyLock<Regex> = LazyLock::new(|| {
    one_line_of(&[
        // Test runners: `pass: 5 fail: 0 skip: 1 1,234ms`
        r"pass: \d+ fail: 0 skip: \d+(?: [\d,]+ms)?",
        // Build tools: `OK warnings: 2 errors: 0 1,234ms`
        r"OK warnings: \d+ errors: \d+(?: [\d,]+ms)?",
        // Linters and formatters: `eslint OK 0 issues`, `ruff OK (3 files formatted)`
        r"[\w-]+ OK (?:0 issues|\(\d+ files formatted\))",
        // `npm install added: 1 removed: 0 changed: 0 warnings: 0`. This form has
        // no place for a failure.
        r"\w+ install added: \d+ removed: \d+ changed: \d+ warning(?:s| lines): \d+",
        // yarn 1 gives no count.
        r"yarn install OK",
        // `npm audit critical: 0 high: 0 moderate: 0 low: 0 total: 0`
        r"\w+ audit critical: 0 high: 0 moderate: 0 low: 0 total: 0",
        // `npm outdated 0 packages`
        r"\w+ outdated 0 packages",
        // `pip check 0 issues`
        r"\w+ check 0 issues",
        // `npm list 4 total 0 flagged`
        r"\w+ list \d+ total 0 flagged",
        // Infrastructure tools. These forms have no place for a failure.
        // `aws Buckets 3 items`, `gh list 3 items`
        r"(?:aws|gh) \w+ \d+ \w+",
        // `skim eslint --json`: `{"tool":"eslint","errors":0,"warnings":0,"groups":[]}`,
        // or the same object as the `result` of a view with `"tier":"degraded"`
        r#"(?:\{"tier":"degraded",.*"result":)?\{"tool":"[\w-]+","errors":0,"warnings":0,"groups":\[\].*"#,
        // `skim npm test --json`: `"pass: 3 fail: 0 skip: 0"`
        r#"(?:\{"tier":"degraded",.*"result":)?"(?:pass: \d+ fail: 0 |[\w-]+ OK ).*"#,
    ])
});

/// A summary of skim that shows a failure, one full line too.
static FAILURE: LazyLock<Regex> = LazyLock::new(|| {
    one_line_of(&[
        // `pass: 4 fail: 1 skip: 0 1,234ms`
        r"pass: \d+ fail: [1-9]\d* skip: \d+(?: [\d,]+ms)?",
        // `FAILED warnings: 0 errors: 3`
        r"FAILED warnings: \d+ errors: \d+(?: [\d,]+ms)?",
        // `eslint 2 errors, 3 warnings`
        r"[\w-]+ \d+ errors, \d+ warnings",
        // The list form of a lint report: ` 18:9 undefined: openStore [typecheck]`
        r" \d+(?::\d+)? .+ \[[\w-]+\]",
        // `npm audit critical: 1 high: 1 moderate: 0 low: 0 total: 2`
        r"\w+ audit critical: \d+ high: \d+ moderate: \d+ low: \d+ total: [1-9]\d*",
        // `npm outdated 3 packages`
        r"\w+ outdated [1-9]\d* packages",
        // `npm list 4 total 1 flagged`
        r"\w+ list \d+ total [1-9]\d* flagged",
    ])
});

fn one_line_of(forms: &[&str]) -> Regex {
    Regex::new(&format!("(?m)^(?:{})$", forms.join("|"))).unwrap()
}

/// One fake tool: the words after `skim`, and what the tool prints.
struct Row {
    argv: &'static [&'static str],
    /// The report of a good run.
    good: Text,
    /// What the tool prints on stderr next to that report.
    progress: &'static str,
    /// The report of a run with failures, and a part of it that must show.
    failing: Option<(Text, &'static str)>,
    /// The exit code of a run with failures.
    code: i32,
    /// Whether skim parses a run that ends with `code`. If not, it forwards the
    /// text of each failed run.
    parsed: bool,
    /// Whether the summary can show. If not, it is never shorter than the text of
    /// the tool.
    summary_shows: bool,
    /// Whether skim has no proof for a run that passed. Then the text of the tool
    /// shows as it is.
    raw_when_passed: bool,
    /// The whole stderr of such a run, if the typed command prints its text there and
    /// not the JSON that skim asked for. Its stdout is empty.
    raw_stderr: Option<&'static str>,
    /// Whether the tool prints nothing when it finds nothing. Then skim prints nothing
    /// too, and only its JSON view shows that the parser knows the report.
    silent_when_clean: bool,
    /// The npm script that starts the tool.
    script: Option<&'static str>,
    /// The JSON reports that the tool writes to a file, for a good run and for a run
    /// with failures.
    files: Option<(Text, Text)>,
    json: JsonFlag,
}

/// What `--json` after the command does.
#[derive(Clone, Copy, PartialEq)]
enum JsonFlag {
    Unknown,
    /// skim gives its own JSON view.
    View,
    /// The tool gives its report in JSON, and the reader asked for that report.
    Tool,
}

/// A text that a tool prints.
#[derive(Clone, Copy)]
enum Text {
    /// A file in `tests/fixtures/cmd`.
    File(&'static str),
    Inline(&'static str),
}

impl Text {
    fn read(self) -> String {
        match self {
            Self::Inline(text) => text.to_string(),
            Self::File(name) => {
                let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cmd");
                std::fs::read_to_string(base.join(name)).unwrap()
            }
        }
    }
}

const fn row(argv: &'static [&'static str], good: Text) -> Row {
    Row {
        argv,
        good,
        progress: "",
        failing: None,
        code: 1,
        parsed: true,
        summary_shows: true,
        raw_when_passed: false,
        raw_stderr: None,
        silent_when_clean: false,
        script: None,
        json: JsonFlag::Unknown,
        files: None,
    }
}

impl Row {
    const fn failing(mut self, report: Text, part: &'static str) -> Self {
        self.failing = Some((report, part));
        self
    }

    const fn progress(mut self, text: &'static str) -> Self {
        self.progress = text;
        self
    }

    const fn code(mut self, code: i32) -> Self {
        self.code = code;
        self
    }

    const fn forwarded(mut self) -> Self {
        self.parsed = false;
        self
    }

    const fn summary_never_shows(mut self) -> Self {
        self.summary_shows = false;
        self
    }

    const fn raw_when_passed(mut self) -> Self {
        self.raw_when_passed = true;
        self
    }

    const fn raw_stderr_when_passed(mut self, text: &'static str) -> Self {
        self.raw_stderr = Some(text);
        self.raw_when_passed()
    }

    const fn silent_when_clean(mut self) -> Self {
        self.silent_when_clean = true;
        self
    }

    const fn script(mut self, script: &'static str) -> Self {
        self.script = Some(script);
        self
    }

    const fn json(mut self, json: JsonFlag) -> Self {
        self.json = json;
        self
    }

    const fn files(mut self, good: Text, failing: Text) -> Self {
        self.files = Some((good, failing));
        self
    }

    fn name(&self) -> String {
        match self.script {
            Some(script) => format!("{} ({script})", self.argv.join(" ")),
            None => self.argv.join(" "),
        }
    }
}

/// One run of a row.
struct Cell<'a> {
    kind: &'static str,
    stdout: &'a str,
    stderr: &'a str,
    /// The exit code of the tool. `None`: a signal kills it.
    code: Option<i32>,
    /// A text that must show next to the cause.
    also: Option<&'a str>,
    /// Set `SKIM_DEBUG=1`.
    debug: bool,
    /// Add `--json` to the command.
    json: bool,
}

impl<'a> Cell<'a> {
    fn new(kind: &'static str, code: Option<i32>, stdout: &'a str, stderr: &'a str) -> Self {
        Self {
            kind,
            stdout,
            stderr,
            code,
            also: None,
            debug: false,
            json: false,
        }
    }

    fn also(mut self, text: Option<&'a str>) -> Self {
        self.also = text;
        self
    }

    fn debug(mut self) -> Self {
        self.debug = true;
        self
    }

    fn json(mut self) -> Self {
        self.json = true;
        self
    }

    fn name(&self) -> String {
        match self.code {
            Some(code) => format!("{} | exit {code}", self.kind),
            None => format!("{} | killed", self.kind),
        }
    }
}

/// What skim gave.
struct Shown {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

impl Shown {
    fn matches(&self, form: &Regex) -> bool {
        form.is_match(&self.stdout) || form.is_match(&self.stderr)
    }

    /// The start of both streams, in one line.
    fn start(&self) -> String {
        let text: String = format!("{}{}", self.stdout, self.stderr)
            .chars()
            .take(160)
            .collect();
        text.replace('\n', "\\n")
    }

    /// Why this is a wrong answer to `cell`, with the name of the cell.
    fn fault(&self, cell: &Cell) -> Option<String> {
        let why = self.wrong(cell)?;
        Some(format!("{}: {why}", cell.name()))
    }

    fn wrong(&self, cell: &Cell) -> Option<String> {
        let code_is_right = match cell.code {
            Some(code) => self.code == Some(code),
            None => self.code != Some(0),
        };
        if !code_is_right {
            return Some(format!("exit code {:?}", self.code));
        }
        let both = format!("{}\n{}", self.stdout, self.stderr);
        let mut wrong = Vec::new();
        if cell.stdout.contains(CAUSE) || cell.stderr.contains(CAUSE) {
            match both.matches(CAUSE).count() {
                0 => wrong.push("hides the cause".to_string()),
                1 => {}
                count => wrong.push(format!("shows the cause {count} times")),
            }
        }
        if let Some(part) = cell.also
            && !both.contains(part)
        {
            let part: String = part.chars().take(30).collect();
            wrong.push(format!("hides {part:?} of the report"));
        }
        if cell.code != Some(0) && self.matches(&SUCCESS) {
            wrong.push("reads as a success".to_string());
        }
        (!wrong.is_empty()).then(|| format!("{}: {}", wrong.join(", "), self.start()))
    }
}

/// The fake tools of one test. All runs of a tool use one script: macOS checks
/// each new program at its first start, and that takes longer than the run.
#[derive(Default)]
struct Tools(BTreeMap<&'static str, TempDir>);

impl Tools {
    /// The folder with the tool of `row`, and with the npm script of the row.
    fn folder(&mut self, row: &Row) -> PathBuf {
        let tool = row.argv[0];
        let dir = self.0.entry(tool).or_insert_with(|| {
            let dir = TempDir::new().unwrap();
            let dir_path = dir.path().display();
            let script = if tool == "vitest" {
                common::vitest_script(dir.path(), &format!(". '{dir_path}/fake.end'"))
            } else {
                format!(
                    "#!/bin/sh\ncat '{dir_path}/fake.out'\ncat '{dir_path}/fake.err' >&2\n. '{dir_path}/fake.end'\n",
                )
            };
            common::write_stub_script(dir.path(), tool, &script);
            dir
        });
        if let (Some(script), Some(name)) = (row.script, row.argv.last()) {
            let package = serde_json::json!({ "scripts": { *name: script } });
            std::fs::write(dir.path().join("package.json"), package.to_string()).unwrap();
        }
        dir.path().to_path_buf()
    }
}

/// Set the JSON report that the tool of `row` writes to a file.
fn set_file(dir: &Path, row: &Row, failing: bool) {
    if let Some((good, with_failures)) = row.files {
        let report = if failing { with_failures } else { good };
        std::fs::write(dir.join("fake.json"), report.read()).unwrap();
    }
}

fn run(dir: &Path, row: &Row, cell: &Cell) -> Shown {
    let end = match cell.code {
        Some(code) => format!("exit {code}"),
        None => "kill -9 $$".to_string(),
    };
    std::fs::write(dir.join("fake.out"), cell.stdout).unwrap();
    std::fs::write(dir.join("fake.err"), cell.stderr).unwrap();
    std::fs::write(dir.join("fake.end"), end).unwrap();

    let mut cmd = common::skim_sandboxed_std(dir, &common::skim_bin());
    cmd.args(row.argv)
        .args(cell.json.then_some("--json"))
        .envs(cell.debug.then_some(("SKIM_DEBUG", "1")))
        .env("PATH", common::stub_path(dir))
        // The token count of a debug build takes 20 times as long as the rest.
        .env("SKIM_DISABLE_ANALYTICS", "1")
        .current_dir(dir);
    let output = common::run_bounded(cmd);
    Shown {
        code: output.status.code(),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// Run each row with each output, and collect all faults.
fn check(rows: &[Row]) {
    let mut tools = Tools::default();
    let mut faults = Vec::new();
    for row in rows {
        let dir = tools.folder(row);
        let mut found = faults_without_a_failing_report(&dir, row);
        found.extend(faults_next_to_a_failing_report(&dir, row));
        found.extend(faults_of_a_run_that_passes(&dir, row));
        faults.extend(
            found
                .iter()
                .map(|fault| format!("{} | {fault}", row.name())),
        );
    }
    assert!(
        faults.is_empty(),
        "{} faults:\n{}",
        faults.len(),
        faults.join("\n")
    );
}

fn faults_of(dir: &Path, row: &Row, cells: &[Cell]) -> Vec<String> {
    cells
        .iter()
        .filter_map(|cell| run(dir, row, cell).fault(cell))
        .collect()
}

/// A good JSON report with the cause in a field that no parser knows.
fn with_cause_inside(good: &str) -> Option<String> {
    let mut report: serde_json::Value = serde_json::from_str(good).ok()?;
    match &mut report {
        serde_json::Value::Object(fields) => {
            fields.insert("error".to_string(), CAUSE.into());
        }
        serde_json::Value::Array(items) => items.push(serde_json::json!({ "error": CAUSE })),
        _ => return None,
    }
    Some(report.to_string())
}

/// The report counts no failure, or there is no report.
fn faults_without_a_failing_report(dir: &Path, row: &Row) -> Vec<String> {
    set_file(dir, row, false);
    let good = row.good.read();
    let half: String = good.chars().take(good.chars().count() / 2).collect();
    let good_then_cause = format!("{good}\n{CAUSE}\n");
    let code = Some(row.code);

    let mut ends = vec![Some(1), Some(2), None];
    if !ends.contains(&code) {
        ends.push(code);
    }
    let mut cells = Vec::new();
    for (kind, stdout, stderr) in [
        ("no output", "", ""),
        ("unknown text", "some text\n", CAUSE),
        ("half a report", half.as_str(), CAUSE),
        ("good report", good.as_str(), CAUSE),
    ] {
        cells.extend(ends.iter().map(|end| Cell::new(kind, *end, stdout, stderr)));
    }
    cells.extend([
        Cell::new("cause on stdout", code, &good_then_cause, ""),
        Cell::new("cause on stdout, warning", code, &good_then_cause, WARNING),
        Cell::new("error report, warning", code, ERROR_REPORT, WARNING),
    ]);
    let cause_in_report = with_cause_inside(&good);
    if let Some(report) = &cause_in_report {
        cells.push(Cell::new(
            "cause in a good report, warning",
            code,
            report,
            WARNING,
        ));
    }
    if row.json != JsonFlag::Unknown {
        let report = (row.json == JsonFlag::Tool).then(|| good.trim());
        cells.extend([
            Cell::new("--json, good report", code, &good, CAUSE)
                .also(report)
                .json(),
            Cell::new("--json, error report, warning", code, ERROR_REPORT, WARNING).json(),
        ]);
    }
    let mut faults = faults_of(dir, row, &cells);

    // With `SKIM_DEBUG=1`, skim names a run that it forwards without a parser.
    let cell = Cell::new("good report, no cause", code, &good, "").debug();
    let shown = run(dir, row, &cell);
    faults.extend(shown.fault(&cell));
    let forwarded = shown.stderr.contains("raw output (not compressed)");
    if forwarded == row.parsed {
        faults.push(format!(
            "{}: parsed: {}, and the row says {}",
            cell.name(),
            !forwarded,
            row.parsed
        ));
    }
    faults
}

/// The report counts one or more failures, but not the second cause.
fn faults_next_to_a_failing_report(dir: &Path, row: &Row) -> Vec<String> {
    let Some((report, part)) = row.failing else {
        return Vec::new();
    };
    set_file(dir, row, true);
    let report = report.read();
    assert!(report.contains(part), "{} has no `{part}`", row.name());
    let report_then_cause = format!("{report}\n{CAUSE}\n");
    let code = Some(row.code);
    let mut cells = vec![
        Cell::new("failing report, cause on stderr", code, &report, CAUSE).also(Some(part)),
        Cell::new(
            "failing report, cause on stdout",
            code,
            &report_then_cause,
            "",
        )
        .also(Some(part)),
    ];
    if row.json != JsonFlag::Unknown {
        cells.push(
            Cell::new("--json, failing report", code, &report, CAUSE)
                .also(Some(part))
                .json(),
        );
    }
    faults_of(dir, row, &cells)
}

/// Exit code 0 stays, whatever the text says. This also proves that the parser
/// knows the reports of the row: skim gives its summary. A row without this proof
/// can not find a fault.
fn faults_of_a_run_that_passes(dir: &Path, row: &Row) -> Vec<String> {
    set_file(dir, row, false);
    let good = row.good.read();
    let mut faults = Vec::new();
    let mut pass = |kind, report: &str| {
        let cell = Cell::new(kind, Some(0), report, row.progress);
        let shown = run(dir, row, &cell);
        faults.extend(shown.fault(&cell));
        shown
    };
    let passed = pass("good report", &good);
    let failing = row.failing.map(|(report, _)| report.read());
    if let Some(report) = &failing {
        set_file(dir, row, true);
        pass("failing report", report);
    }

    let json_view = || run(dir, row, &Cell::new("", Some(0), &good, "").json());
    let known = if passed.code != Some(0) {
        // This is a fault already, and it changes the text too.
        true
    } else if row.silent_when_clean {
        passed.start().is_empty() && json_view().matches(&SUCCESS)
    } else if row.raw_when_passed {
        // The whole text of the tool, and no summary of it.
        match row.raw_stderr {
            Some(text) => passed.stdout.is_empty() && passed.stderr == text,
            None => passed.stdout == good && passed.stderr == row.progress,
        }
    } else if !row.summary_shows {
        passed.stdout == good
    } else if passed.matches(&SUCCESS) {
        true
    } else {
        // The report is too short for a summary. The JSON view or the report of a
        // failed run shows one.
        let failed_view = |report: &String| {
            run(dir, row, &Cell::new("", Some(row.code), report, "")).matches(&FAILURE)
        };
        good.trim().len() <= SHORT_REPORT
            && (failing.as_ref().is_some_and(failed_view)
                || row.json == JsonFlag::View && json_view().matches(&SUCCESS))
    };
    if !known {
        faults.push(format!(
            "no summary after exit 0, so the parser does not know the report: {}",
            passed.start()
        ));
    }
    faults
}

/// The report of `go test -json` for two packages that pass.
const GO_PASS: &str = r#"{"Action":"run","Package":"example.com/a","Test":"TestAdd"}
{"Action":"pass","Package":"example.com/a","Test":"TestAdd","Elapsed":0.001}
{"Action":"output","Package":"example.com/a","Output":"ok  \texample.com/a\t0.005s\n"}
{"Action":"pass","Package":"example.com/a","Elapsed":0.005}
{"Action":"run","Package":"example.com/b","Test":"TestSub"}
{"Action":"pass","Package":"example.com/b","Test":"TestSub","Elapsed":0.001}
{"Action":"output","Package":"example.com/b","Output":"ok  \texample.com/b\t0.005s\n"}
{"Action":"pass","Package":"example.com/b","Elapsed":0.005}
"#;

#[test]
fn a_failed_test_runner_never_looks_like_a_success() {
    use Text::{File, Inline};
    let vitest_pass = File("test/vitest_pass.json");
    let vitest_fail = File("test/vitest_fail.json");
    let go_pass = format!(
        "{GO_PASS}{}{}",
        GO_PASS.replace(".com/", ".net/"),
        GO_PASS.replace(".com/", ".org/")
    )
    .leak();
    check(&[
        row(&["cargo", "test"], File("test/cargo_pass.json"))
            .failing(File("test/cargo_fail.json"), "test_b")
            .code(101),
        row(
            &["cargo", "nextest", "run"],
            File("test/cargo_nextest_pass.txt"),
        )
        .failing(File("test/cargo_nextest_fail.txt"), "test_b")
        .code(101)
        .forwarded(),
        row(&["go", "test", "./..."], Inline(go_pass))
            .failing(File("test/go_test_fail.json"), "expected 0, got 1"),
        // A test that passes can print `FAIL`.
        row(
            &["go", "test", "-v", "./..."],
            Inline(
                "=== RUN   TestLog\nFAIL\n--- PASS: TestLog (0.00s)\n=== RUN   TestAdd\n\
                 --- PASS: TestAdd (0.00s)\nPASS\nok  \texample.com/a\t0.105s\n",
            ),
        )
        .raw_when_passed(),
        row(&["pytest"], File("test/pytest_pass.txt"))
            .failing(File("test/pytest_fail.txt"), "test_divide"),
        row(&["vitest", "run"], File("test/vitest_run/pass.out"))
            .failing(File("test/vitest_run/to_equal.out"), "× maps a user")
            .files(
                File("test/vitest_run/pass.json"),
                File("test/vitest_run/to_equal.json"),
            ),
        row(&["jest"], vitest_pass).failing(vitest_fail, "math > divides"),
        row(&["playwright", "test"], File("test/playwright_pass.json"))
            .failing(File("test/playwright_fail.json"), "should work"),
        row(&["cypress", "run"], File("test/cypress_pass.json"))
            .failing(File("test/cypress_fail.json"), "should login successfully"),
        row(&["dotnet", "test"], File("test/dotnet_pass.txt")).failing(
            File("test/dotnet_fail.txt"),
            "Add_TwoPositiveNumbers_ReturnsSum",
        ),
        row(&["swift", "test"], File("test/swift_pass.txt"))
            .failing(File("test/swift_fail.txt"), "testFailingExample"),
        row(&["npm", "test"], vitest_pass)
            .failing(vitest_fail, "math > divides")
            .script("vitest run")
            .json(JsonFlag::View),
        row(&["npm", "run", "unit"], vitest_pass)
            .failing(vitest_fail, "math > divides")
            .script("jest"),
    ]);
}

/// Causes that vitest prints and that its JSON report does not have, or has only in
/// part. Each run is a recorded one ([`common::vitest_run`]).
///
/// The reader gets the text of vitest, so each cause shows, and it shows one time.
#[test]
fn a_failed_vitest_run_shows_each_cause_of_its_own_text() {
    let cases: &[(&str, &[&str])] = &[
        (
            "to_equal",
            &[
                " FAIL  t/diff.test.js > maps a user\n",
                "-   \"role\": \"guest\",\n+   \"role\": \"admin\",\n",
            ],
        ),
        (
            "before_all",
            &[" FAIL  t/hook.test.js > users\nError: database is down\n"],
        ),
        (
            "before_all_and_test",
            &[
                " FAIL  t/both.test.js > orders\nError: queue is down\n",
                " FAIL  t/both.test.js > total\nAssertionError: expected 1 to be 2 ",
            ],
        ),
        (
            "outside_a_test",
            &[
                " FAIL  t/unh.test.js > total\nAssertionError: expected 1 to be 2 ",
                "Error: job crashed\n",
            ],
        ),
        (
            "coverage_limit",
            &["ERROR: Coverage for lines (50%) does not meet global threshold (90%)\n"],
        ),
        (
            "load",
            &[" FAIL  t/load.test.js [ t/load.test.js ]\n\
               Error: Cannot find module './nope.js' imported from /w/t/load.test.js\n"],
        ),
    ];
    let mut faults = Vec::new();
    for (case, causes) in cases {
        let (out, err, report) = common::vitest_run(case);
        let dir = TempDir::new().unwrap();
        common::make_vitest_stub(dir.path(), &out, &err, &report, 1);
        let mut cmd = common::skim_sandboxed_std(dir.path(), &common::skim_bin());
        cmd.args(["vitest", "run"])
            .env("PATH", common::stub_path(dir.path()))
            .env("SKIM_DISABLE_ANALYTICS", "1");
        let output = common::run_bounded(cmd);
        let stdout = String::from_utf8(output.stdout).unwrap();
        let stderr = String::from_utf8(output.stderr).unwrap();

        let shown = format!("{stdout}{stderr}");
        for cause in *causes {
            let count = shown.matches(cause).count();
            if count != 1 {
                faults.push(format!("{case}: shows {cause:?} {count} times"));
            }
        }
        if stdout != out || stderr != err {
            let start: String = shown.chars().take(120).collect();
            faults.push(format!("{case}: not the text of vitest: {start:?}"));
        }
        if output.status.code() != Some(1) {
            faults.push(format!("{case}: exit code {:?}", output.status.code()));
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

/// Causes that a tool prints next to a failed test, or in a form that is easy to take
/// for a harmless line. Each cause must show, in the summary, in the list or in the
/// output of the tool.
///
/// The files are recorded runs: go 1.27.4, swift 6.2.3 and pytest 8.4.2. Playwright
/// was not installed, so its reports are written from the known form.
#[test]
fn a_failed_run_shows_each_cause_that_its_tool_prints() {
    use Text::File;
    const GO: &[&str] = &["go", "test", "."];
    const GO_VERBOSE: &[&str] = &["go", "test", "-v", "."];
    const PYTEST: &[&str] = &["pytest"];
    const SWIFT: &[&str] = &["swift", "test"];
    const PLAYWRIGHT: &[&str] = &["playwright", "test"];
    const PRINTED: &str = "> Error: the queue is closed\n";
    let printed = |report: Text| format!("{PRINTED}{}", report.read());
    let cases: &[FailedRun] = &[
        (
            "a go test fails first and passes later",
            GO,
            File("test/failed_run/go_count_flaky.json").read(),
            &[
                "--- FAIL: TestFlaky (0.00s)\n",
                "    flaky_test.go:10: connection refused on port 5432\n",
            ],
        ),
        (
            "as before, and another go test fails each time",
            GO,
            File("test/failed_run/go_count_two_tests.json").read(),
            &[
                "    a_test.go:7: want 1, got 2\n--- FAIL: TestBad (0.00s)\n",
                "    a_test.go:12: connection refused\n--- FAIL: TestFlaky (0.00s)\n",
            ],
        ),
        (
            "as before, with -v",
            GO_VERBOSE,
            File("test/failed_run/go_count_verbose.txt").read(),
            &[
                "    a_test.go:7: want 1, got 2\n--- FAIL: TestBad (0.00s)\n",
                "    a_test.go:12: connection refused\n--- FAIL: TestFlaky (0.00s)\n",
            ],
        ),
        (
            "go gives a panic to a test that passed",
            GO,
            File("test/failed_run/go_panic_in_passed_test.json").read(),
            &[
                "    a_test.go:8: want 1, got 2\n",
                "panic: worker lost its database\n\ngoroutine 21 [running]:\n",
                "created by example.com/p.TestWorker in goroutine 19\n",
                "=== RUN   TestWorker\n",
            ],
        ),
        (
            "go tests print lines with the start of a go line",
            GO,
            File("test/failed_run/go_printed_headers.json").read(),
            &[
                "=== server log: connection refused by db:5432 ===\n",
                "--- worker: the queue is closed\n",
                "    a_test.go:10: want 200, got 500\n",
            ],
        ),
        (
            "swift gives the comment of an issue on the next line",
            SWIFT,
            File("test/failed_run/swift_issue_comment.txt").read(),
            &[
                "↳ the server did not start: port 5432 is in use\n",
                "↳ the cache key has no tenant\n",
            ],
        ),
        (
            "a swift test prints lines with the start of a swift line",
            SWIFT,
            File("test/failed_run/swift_printed_arrows.txt").read(),
            &[
                "➜ db:5432 refused the connection\n",
                "◇ the worker stopped: no database\n",
            ],
        ),
        (
            "a pytest failure holds a line in the form of a section header",
            PYTEST,
            File("test/failed_run/pytest_banner.txt").read(),
            &["===== server log: connection refused by db:5432 =====\n"],
        ),
        (
            "a pytest failure holds lines in the form of the last lines",
            PYTEST,
            File("test/failed_run/pytest_printed_lines.txt").read(),
            &[
                "1 error in 0.30s: no answer from db:5432\n",
                "-- Docs: see the server log\n",
                "E   KeyError: 'user'\n",
            ],
        ),
        (
            "as before, with -s",
            PYTEST,
            File("test/failed_run/pytest_printed_lines_no_capture.txt").read(),
            &[
                "ERROR db:5432 refused the connection\n",
                "platform service is down\n",
                "retry ...\n",
                "1 error in 0.30s: no answer from db:5432\n",
                "-- Docs: see the server log\n",
            ],
        ),
        (
            "a playwright test fails first and passes later",
            PLAYWRIGHT,
            playwright_report(&[BROKEN, FLAKY]),
            &["Error: no title", "loads cart", "Error: 502 from cart"],
        ),
        (
            "a playwright test passes, but it is marked with test.fail()",
            PLAYWRIGHT,
            playwright_report(&[BROKEN, FIXED]),
            &[
                "Error: no title",
                "known bug 12",
                "\"expectedStatus\": \"failed\"",
            ],
        ),
        (
            "a playwright test prints the cause",
            PLAYWRIGHT,
            playwright_report(&[BROKEN, PRINTS]),
            &["Error: no title", "server log: connection refused"],
        ),
        (
            "a jest test prints a line in the form of an npm line",
            &["jest"],
            printed(File("test/vitest_fail.json")),
            &[PRINTED],
        ),
        (
            "as before, with cypress",
            &["cypress", "run"],
            printed(File("test/cypress_fail.json")),
            &[PRINTED],
        ),
        (
            "as before, with playwright",
            PLAYWRIGHT,
            printed(File("test/playwright_fail.json")),
            &[PRINTED],
        ),
    ];
    check_causes(cases);
}

/// A failed run: its name, the command, the text of the tool, and the causes in it.
type FailedRun<'a> = (&'a str, &'a [&'a str], String, &'a [&'a str]);

/// Each cause must show, word for word, and the exit code of the tool stays.
fn check_causes(cases: &[FailedRun]) {
    let mut faults = Vec::new();
    for (case, argv, report, causes) in cases {
        let exit = match argv[0] {
            "cargo" => 101,
            "tsc" => 2,
            _ => 1,
        };
        let (code, stdout, stderr) = run_fake(argv, report, "", &format!("exit {exit}"));
        if code != Some(exit) {
            faults.push(format!("{case}: exit code {code:?}"));
        }
        for cause in *causes {
            if !format!("{stdout}{stderr}").contains(cause) {
                faults.push(format!("{case}: no {cause:?}"));
            }
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

/// The same for the build tools, the linters and the package tools.
///
/// The files are recorded runs: tsc 6.0.3, rustc 1.96.0, ruff 0.15.6 and ESLint 10.17.0.
/// golangci-lint, mypy, rubocop and the npm report are written from the known form.
#[test]
fn a_failed_build_lint_or_audit_shows_each_cause_that_its_tool_prints() {
    use Text::{File, Inline};
    const CARGO: &[&str] = &["cargo", "build"];
    const RUFF: &[&str] = &["ruff", "check"];
    const RUFF_JSON: &[&str] = &["ruff", "check", "--output-format", "json"];
    check_causes(&[
        (
            "tsc tells on the next lines why a type does not fit",
            &["tsc"],
            File("build/failed_run/tsc_detail_lines.txt").read(),
            &[
                "        Type 'number' is not assignable to type 'string'.\n",
                "    Argument of type 'boolean' is not assignable to parameter of type 'number'.\n",
            ],
        ),
        (
            "rustc gives the text of the linker in a note",
            CARGO,
            File("build/failed_run/cargo_linker.json").read(),
            &[
                "error: linking with `cc` failed: exit status: 1\n",
                "  = note: Undefined symbols for architecture arm64:\n            \
                 \"_missing_symbol\", referenced from:\n",
                "ld: symbol(s) not found for architecture arm64\n",
            ],
        ),
        (
            "rustc gives the message of a macro that panics in a help line",
            CARGO,
            File("build/failed_run/cargo_macro_panic.json").read(),
            &[
                "error: proc-macro derive panicked\n --> app/src/main.rs:1:10\n",
                "  = help: message: no field `id`\n",
                "  = help: message: DATABASE_URL must be set\n",
                "error[E0308]: mismatched types: expected `i32`, found `&str` in app/src/main.rs:4",
            ],
        ),
        (
            "rustc gives the cause in a label or in a note",
            CARGO,
            File("build/failed_run/cargo_labels_and_notes.json").read(),
            &[
                "error[E0308]: mismatched types: expected `u16`, found `&str` in src/main.rs:8\n",
                "           `Key: Eq`\n           `Key: Hash`\n",
                "- has type `Rc<i32>` which is not `Send`\n",
            ],
        ),
        (
            "rustc gives a message of its own to the place that needs a constant",
            CARGO,
            File("build/failed_run/cargo_notes_after_an_error.json").read(),
            &[
                "error[E0080]: evaluation panicked: buffer is too small",
                "note: the above error was encountered while instantiating `fn Buf::<2>::new`\n \
                 --> src/main.rs:3:22\n",
            ],
        ),
        (
            "ruff gives a syntax error a name in place of a code",
            RUFF_JSON,
            File("lint/failed_run/ruff_syntax_error.json").read(),
            &["unexpected EOF while parsing"],
        ),
        (
            "ruff gives a file that it can not read a code",
            RUFF_JSON,
            File("lint/failed_run/ruff_missing_file.json").read(),
            &["No such file or directory (os error 2)"],
        ),
        (
            "golangci-lint gives a compile error to `typecheck`",
            &["golangci-lint", "run"],
            File("lint/failed_run/golangci_typecheck.json").read(),
            &[
                "cmd/main.go\n",
                "\n 12:7 undefined: openStore [typecheck]\n",
            ],
        ),
        (
            "mypy gives many errors the code `misc`",
            &["mypy", "."],
            Inline(MYPY_MISC).read(),
            &[
                "app/api.py\n",
                "\n 52 error: Class cannot subclass \"Base\" (has type \"Any\") [misc]\n",
            ],
        ),
        (
            "rubocop gives a syntax error to a cop",
            &["rubocop"],
            File("lint/failed_run/rubocop_syntax.json").read(),
            &["unexpected token kEND"],
        ),
        (
            "the JSON of ESLint gives an error about a rule to that rule",
            &["eslint", "--format", "json", "."],
            File("lint/failed_run/eslint_rule_not_found.json").read(),
            &[
                " 2:1 Definition for rule 'react-hooks/exhaustive-deps' was not found. \
                 [react-hooks/exhaustive-deps]\n",
                " 4:1 Inline configuration for rule \"curly\" is invalid: [curly]\n",
                "Value \"sometimes\" should be equal to one of the allowed values.\n",
            ],
        ),
        (
            "the text of ESLint gives an error about a rule to that rule",
            &["eslint", "."],
            Inline(ESLINT_RULE_ERRORS).read(),
            &[
                "Definition for rule 'react-hooks/exhaustive-deps' was not found  ",
                "Inline configuration for rule \"curly\" is invalid:\n",
                "\tValue \"sometimes\" should be equal to one of the allowed values.\n",
            ],
        ),
        (
            "the text of ruff gives a file that does not parse or that it can not read",
            RUFF,
            Inline(RUFF_FILE_ERRORS).read(),
            &[
                "invalid-syntax: unexpected EOF while parsing\n",
                "E902 No such file or directory (os error 2)\n",
            ],
        ),
        (
            "an npm package has two advisories",
            &["npm", "audit"],
            File("pkg/failed_run/npm_audit_two_advisories.json").read(),
            &[
                "npm audit critical: 1 high: 0 moderate: 0 low: 0 total: 1\n",
                "GHSA-29mw-wpgm-hmr9 lodash: Regular Expression Denial of Service (ReDoS) in \
                 lodash (moderate)\n",
                "GHSA-jf85-cpcp-j695 lodash: Prototype Pollution in lodash (critical)\n",
            ],
        ),
    ]);
}

/// The errors of `eslint_rule_not_found.json` in the form of the default formatter.
const ESLINT_RULE_ERRORS: &str = "\n/w/es/a.js\n  \
    2:1  error  Definition for rule 'react-hooks/exhaustive-deps' was not found  react-hooks/exhaustive-deps\n  \
    4:1  error  Inline configuration for rule \"curly\" is invalid:\n\
    \tValue \"sometimes\" should be equal to one of the allowed values.\n\
    \tValue \"sometimes\" should be equal to one of the allowed values.\n\
    \tValue [\"sometimes\"] should match some schema in anyOf.\n  curly\n  \
    5:1  error  'c' is not defined  no-undef\n\n\u{2716} 3 problems (3 errors, 0 warnings)\n\n";

/// The text of ruff in the form of its format `full`.
const RUFF_FILE_ERRORS: &str = "invalid-syntax: unexpected EOF while parsing\n --> b.py:1:8\n  |\n\
    1 | def f(:\n  |        ^\n  |\n\nE902 No such file or directory (os error 2)\n --> c.py:1:1\n\n\
    Found 2 errors.\n";

/// Two errors of mypy. The code of the second one tells nothing.
const MYPY_MISC: &str = r#"{"file": "app/api.py", "line": 41, "column": 11, "message": "Name \"user\" is not defined", "hint": null, "code": "name-defined", "severity": "error"}
{"file": "app/api.py", "line": 52, "column": 0, "message": "Class cannot subclass \"Base\" (has type \"Any\")", "hint": null, "code": "misc", "severity": "error"}
"#;

/// The text of rustc for an error is no dropped detail, so the notice counts only
/// the errors that have one line. If each error needs its text, the summary is not
/// shorter than that text, and there is no notice.
#[test]
fn the_notice_of_a_build_counts_only_the_errors_that_lost_a_part() {
    let run = |report| {
        let report = Text::File(report).read();
        run_fake(&["cargo", "build"], &report, "", "exit 101")
    };

    let (code, stdout, stderr) = run(CARGO_MIXED);
    assert_eq!(code, Some(101));
    let summary = "FAILED warnings: 0 errors: 3\n";
    assert!(stdout.starts_with(summary), "{stdout}");
    let notice = "[skim] cargo: 2 diagnostics summarised (";
    assert!(stderr.starts_with(notice), "{stderr}");

    let (code, stdout, stderr) = run("build/failed_run/cargo_linker.json");
    assert_eq!((code, stdout.as_str()), (Some(101), ""));
    let text = "error: linking with `cc` failed: exit status: 1\n";
    assert!(stderr.starts_with(text), "{stderr}");
    assert!(!stderr.contains("[skim]"), "{stderr}");
}

/// The name and the message of a lint tell what is wrong. Its notes tell only how to
/// change the lint.
#[test]
fn a_failed_clippy_run_shows_one_line_for_each_lint() {
    let report = Text::File(CLIPPY_DENY).read();
    let (code, stdout, _) = run_fake(&["cargo", "clippy"], &report, "", "exit 101");
    assert_eq!(
        (code, stdout.as_str()),
        (
            Some(101),
            "FAILED warnings: 0 errors: 5\n \
             error[unused_imports]: unused import: `std::collections::HashMap` in src/main.rs:1\n \
             error[clippy::too_many_arguments]: this function has too many arguments (8/7) in \
             src/main.rs:3\n \
             error[clippy::needless_return]: unneeded `return` statement in src/main.rs:4\n \
             error[clippy::len_zero]: length comparison to zero in src/main.rs:9\n \
             error[clippy::out_of_bounds_indexing]: index is out of bounds in src/main.rs:12\n"
        )
    );
}

/// Tests of a Playwright report. The first one fails.
const BROKEN: &str = r#"{"title":"home","ok":false,"tests":[{"expectedStatus":"passed","status":"unexpected","results":[
    {"status":"failed","error":{"message":"Error: no title"},"errors":[{"message":"Error: no title"}],"stdout":[],"stderr":[]}]}]}"#;
const FLAKY: &str = r#"{"title":"loads cart","ok":true,"tests":[{"expectedStatus":"passed","status":"flaky","results":[
    {"status":"failed","error":{"message":"Error: 502 from cart"},"errors":[{"message":"Error: 502 from cart"}],"stdout":[],"stderr":[]},
    {"status":"passed","errors":[],"stdout":[],"stderr":[]}]}]}"#;
const FIXED: &str = r#"{"title":"known bug 12","ok":false,"tests":[{"expectedStatus":"failed","status":"unexpected",
    "annotations":[{"type":"fail"}],"results":[{"status":"passed","errors":[],"stdout":[],"stderr":[]}]}]}"#;
const PRINTS: &str = r#"{"title":"prints","ok":false,"tests":[{"expectedStatus":"passed","status":"unexpected","results":[
    {"status":"failed","error":{"message":"Error: no user"},"errors":[{"message":"Error: no user"}],
    "stdout":[{"text":"server log: connection refused\n"}],"stderr":[]}]}]}"#;

/// The JSON report of a Playwright run: `specs`, and then 20 tests that pass.
fn playwright_report(specs: &[&str]) -> String {
    let passed = r#"{"title":"ok","ok":true,"tests":[{"expectedStatus":"passed","status":"expected",
        "results":[{"status":"passed","errors":[],"stdout":[],"stderr":[]}]}]}"#;
    let count = |status: &str| {
        let status = format!("\"status\":\"{status}\"");
        specs.iter().filter(|spec| spec.contains(&status)).count()
    };
    let specs: Vec<serde_json::Value> = specs
        .iter()
        .chain(&[passed; 20])
        .map(|spec| serde_json::from_str(spec).unwrap())
        .collect();
    let report = serde_json::json!({
        "suites": [{"title": "a.spec.ts", "file": "a.spec.ts", "specs": specs}],
        "errors": [],
        "stats": {"duration": 900, "expected": 20, "skipped": 0,
                  "unexpected": count("unexpected"), "flaky": count("flaky")},
    });
    serde_json::to_string_pretty(&report).unwrap()
}

/// More than one result of a test is no reason to drop the summary of a run that
/// passed.
#[test]
fn a_run_that_passes_with_more_than_one_result_of_a_test_keeps_its_summary() {
    let go = Text::File("test/failed_run/go_count_pass.json").read();
    let cases: &[(&[&str], String, &str)] = &[(
        &["go", "test", "-count=2", "."],
        go,
        "pass: 1 fail: 0 skip: 1 280ms\n",
    )];
    for (argv, report, summary) in cases {
        let (code, stdout, stderr) = run_fake(argv, report, "", "exit 0");
        assert_eq!(
            (code, stdout.as_str(), stderr.as_str()),
            (Some(0), *summary, common::PASSED_VIEW_NOTICE),
            "{argv:?}"
        );
    }

    // A flaky test failed one time, and a summary does not name it.
    let report = playwright_report(&[FLAKY]);
    let (code, stdout, _) = run_fake(&["playwright", "test"], &report, "", "exit 0");
    assert_eq!(code, Some(0));
    assert_eq!(stdout.trim_end(), report.trim_end());
}

#[test]
fn a_failed_build_never_looks_like_a_success() {
    use Text::{File, Inline};
    // With fewer errors, the text of tsc is not longer than the summary and its notice.
    let tsc_fail: String = (10..40)
        .map(|line| {
            format!(
                "src/index.ts({line},5): error TS2322: Type 'string' is not assignable to type 'number'.\n"
            )
        })
        .chain(["src/utils.ts(3,1): error TS1005: ',' expected.\n".to_string()])
        .collect();
    let tsc_fail = Inline(tsc_fail.leak());
    let progress = "   Compiling my-crate v0.1.0 (/work/my-crate)\n    \
                    Finished `dev` profile [unoptimized + debuginfo] target(s) in 0.42s\n";
    check(&[
        row(&["cargo", "build"], File("build/cargo_build_ok.json"))
            .progress(progress)
            .failing(File(CARGO_MIXED), "mismatched types")
            .code(101),
        row(&["cargo", "check"], File("build/cargo_build_ok.json"))
            .progress(progress)
            .failing(File(CARGO_MIXED), "mismatched types")
            .code(101),
        row(&["cargo", "clippy"], File("build/cargo_build_ok.json"))
            .progress(progress)
            .failing(File(CLIPPY_DENY), "unused import")
            .code(101),
        row(&["cargo", "clippy"], File(CARGO_WARNINGS))
            .raw_stderr_when_passed(RENDERED_WARNINGS)
            .code(101),
        row(&["cargo", "fmt", "--check"], Inline(""))
            .failing(File("lint/rustfmt_check_fail.txt"), "src/lib.rs")
            .summary_never_shows(),
        row(&["make"], File("build/make_success.txt"))
            .failing(File("build/make_errors.txt"), "'foo' undeclared")
            .code(2),
        row(&["make"], File("build/make_nothing.txt")).raw_when_passed().code(2),
        row(&["make"], File("build/make_warnings_only.txt")).code(2),
        row(&["tsc"], Inline(""))
            .failing(tsc_fail, "TS1005")
            .code(2),
        row(
            &["gradle", "build"],
            Inline("> Task :compileJava\n> Task :processResources\n> Task :classes\n> Task :jar\n> Task :assemble\n> Task :build\n\nBUILD SUCCESSFUL in 2s\n3 actionable tasks: 3 executed\n"),
        )
        .failing(
            Inline(
                "> Task :compileJava FAILED\nsrc/main/java/App.java:10: error: cannot find symbol\n\
                 1 error\n\nFAILURE: Build failed with an exception.\n\nBUILD FAILED in 2s\n",
            ),
            "cannot find symbol",
        ),
        row(
            &["mvn", "package"],
            Inline("[INFO] Scanning for projects...\n[INFO] --------------------------------[ jar ]---------------------------------\n[INFO] --- maven-compiler-plugin:3.11.0:compile (default-compile) @ app ---\n[INFO] Compiling 5 source files with javac [debug target 17] to target/classes\n[INFO] BUILD SUCCESS\n[INFO] Total time:  1.2 s\n"),
        )
        .failing(
            Inline(
                "[INFO] Scanning for projects...\n[ERROR] COMPILATION ERROR : \n\
                 [ERROR] /src/main/java/App.java:[10,5] cannot find symbol\n[INFO] BUILD FAILURE\n\
                 [INFO] Total time:  1.2 s\n",
            ),
            "cannot find symbol",
        ),
        row(&["npm", "run", "build"], Inline(""))
            .failing(tsc_fail, "TS1005")
            .script("tsc --noEmit"),
    ]);
}

#[test]
fn a_failed_linter_never_looks_like_a_success() {
    use Text::{File, Inline};
    let biome_pass = Inline(
        "{\"summary\":{\"changed\":0,\"unchanged\":42,\"warnings\":0,\"errors\":0,\"infos\":0,\"skipped\":0,\"suggestedFixesSkipped\":0,\"diagnosticsNotPrinted\":0,\"duration\":2000345,\"scannerDuration\":1212323},\"diagnostics\":[],\"command\":\"check\"}",
    );
    let biome_fail = File("lint/biome_check_fail.json");
    let eslint_fail = File("lint/eslint_fail.json");
    let eslint_text = File("lint/eslint_text.txt");
    let oxlint_fail = File("lint/oxlint_fail.json");
    let prettier_fail = File("lint/prettier_check_fail.txt");
    // The clean text is shorter than the view and notice. The JSON view proves the parser knows it.
    let black = File("lint/black_check_pass.txt");
    let (code, json, _) = run_fake(
        &["black", "--check", ".", "--json"],
        &black.read(),
        "",
        "exit 0",
    );
    assert_eq!(code, Some(0));
    let view: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(view["errors"], 0);
    check(&[
        row(&["biome", "check"], biome_pass)
            .failing(biome_fail, "noDoubleEquals")
            .json(JsonFlag::View),
        row(&["biome", "format"], File("lint/biome_format_pass.txt"))
            .raw_when_passed()
            .failing(
                File("lint/biome_format_fail.txt"),
                "src/components/Header.tsx",
            )
            .json(JsonFlag::View),
        row(&["black", "--check", "."], black)
            .raw_when_passed()
            .failing(File("lint/black_check_fail.txt"), "src/utils.py")
            .json(JsonFlag::View),
        row(&["dprint", "check"], Inline(""))
            .raw_when_passed()
            .failing(File("lint/dprint_check_fail.txt"), "src/utils.ts")
            .json(JsonFlag::View),
        row(&["dprint", "fmt"], File("lint/dprint_fmt_output.txt"))
            .raw_when_passed()
            .json(JsonFlag::View),
        row(&["eslint", "."], Inline(""))
            .silent_when_clean()
            .failing(eslint_text, "no-explicit-any")
            .json(JsonFlag::View),
        row(
            &["eslint", "--format", "json", "."],
            File("lint/eslint_pass.json"),
        )
        .failing(eslint_fail, "no-explicit-any")
        .json(JsonFlag::View),
        row(&["gofmt", "-l", "."], Inline(""))
            .raw_when_passed()
            .failing(File("lint/gofmt_list_fail.txt"), "cmd/server.go")
            .forwarded()
            .json(JsonFlag::View),
        row(
            &["golangci-lint", "run"],
            Inline("{\"Issues\":[],\"Report\":{}}"),
        )
        .silent_when_clean()
        .failing(File("lint/golangci_fail.json"), "errcheck")
        .json(JsonFlag::View),
        row(&["mypy", "."], Inline(""))
            .failing(File("lint/mypy_fail.json"), "union-attr")
            .json(JsonFlag::View),
        row(&["oxlint"], File("lint/oxlint_pass.json"))
            .failing(oxlint_fail, "eqeqeq")
            .json(JsonFlag::View),
        row(
            &["prettier", "--check", "."],
            File("lint/prettier_check_pass.txt"),
        )
        .raw_when_passed()
        .failing(prettier_fail, "src/utils/format.ts")
        .json(JsonFlag::View),
        row(
            &["prettier", "--write", "."],
            File("lint/prettier_write_output.txt"),
        )
        .raw_when_passed()
        .json(JsonFlag::View),
        row(&["rubocop"], File("lint/rubocop_pass.json"))
            .failing(File("lint/rubocop_fail.json"), "Style/StringLiterals")
            .json(JsonFlag::View),
        row(&["ruff", "check"], Inline("All checks passed!\n"))
            .raw_when_passed()
            .failing(File("lint/ruff_text.txt"), "E501")
            .json(JsonFlag::View),
        row(&["ruff", "check", "--output-format", "json"], Inline("[]"))
            .failing(File("lint/ruff_fail.json"), "E501")
            .json(JsonFlag::View),
        row(&["ruff", "format"], File("lint/ruff_format_pass.txt"))
            .raw_when_passed()
            .failing(File("lint/ruff_format_check_fail.txt"), "src/utils.py")
            .json(JsonFlag::View),
        row(&["rustfmt", "--check", "a.rs"], Inline(""))
            .raw_when_passed()
            .failing(File("lint/rustfmt_check_fail.txt"), "src/lib.rs")
            .json(JsonFlag::View),
        row(&["swiftlint"], Inline(""))
            .progress("Done linting! Found 0 violations, 0 serious in 3 files.\n")
            .failing(File("lint/swiftlint_text.txt"), "force_cast")
            .code(2)
            .json(JsonFlag::View),
        row(
            &["swiftlint", "--reporter", "json"],
            File("lint/swiftlint_pass.json"),
        )
        .failing(File("lint/swiftlint_fail.json"), "force_cast")
        .code(2)
        .json(JsonFlag::View),
        row(&["npm", "run", "lint"], Inline(""))
            .raw_when_passed()
            .failing(eslint_text, "no-explicit-any")
            .script("eslint ."),
        row(&["npm", "run", "lint"], File("lint/eslint_pass.json"))
            .failing(eslint_fail, "no-explicit-any")
            .script("eslint -f json ."),
        row(&["npm", "run", "lint"], biome_pass)
            .failing(biome_fail, "noDoubleEquals")
            .script("biome check ."),
        row(&["npm", "run", "lint"], File("lint/oxlint_pass.json"))
            .failing(oxlint_fail, "eqeqeq")
            .script("oxlint -f json"),
        row(
            &["npm", "run", "lint"],
            File("lint/prettier_check_pass.txt"),
        )
        .raw_when_passed()
        .failing(prettier_fail, "src/utils/format.ts")
        .json(JsonFlag::View)
        .script("prettier --check ."),
    ]);
}

#[test]
fn a_failed_package_tool_never_looks_like_a_success() {
    use Text::{File, Inline};
    let npm_ls = (1..=24)
        .map(|n| format!("├── part-{n}@1.0.0\n"))
        .collect::<String>();
    let npm_ls = format!("demo@1.0.0 /project\n{npm_ls}└── ms@2.1.3\n").leak();
    let pnpm_audit = serde_json::to_string_pretty(&serde_json::json!({
        "actions": [], "advisories": {}, "muted": [],
        "metadata": {
            "vulnerabilities": {"info": 0, "low": 0, "moderate": 0, "high": 0, "critical": 0},
            "dependencies": 145, "devDependencies": 21, "optionalDependencies": 0,
            "totalDependencies": 166
        }
    }))
    .unwrap()
    .leak();
    check(&[

        row(&["cargo", "audit"], File("pkg/cargo_audit_clean.json"))
            .failing(File("pkg/cargo_audit.json"), "RUSTSEC-2024-0001")
            .json(JsonFlag::Tool),
        row(&["npm", "install"], File("pkg/npm_install.json")).json(JsonFlag::Tool),
        row(&["npm", "install"], File("pkg/npm_install_text.txt")),
        row(&["npm", "audit"], File("pkg/npm_audit_clean.json"))
            .failing(File("pkg/npm_audit.json"), "minimist")
            .json(JsonFlag::Tool),
        row(&["npm", "outdated"], Inline("{}"))
            .failing(File("pkg/npm_outdated.json"), "typescript")
            .json(JsonFlag::Tool),
        row(
            &["npm", "ls"],
            Inline(npm_ls),
        )
        .failing(File("pkg/npm_ls.json"), "invalid: debug@4.3.4")
        .json(JsonFlag::Tool),
        row(&["pip", "install", "x"], File("pkg/pip_install.txt")),
        row(&["pip", "check"], File("pkg/pip_check_clean.txt"))
            .failing(File("pkg/pip_check_issues.txt"), "urllib3")
            .summary_never_shows(),
        row(&["pip", "list"], Inline("[]")).failing(File("pkg/pip_outdated.json"), "requests"),
        row(&["pnpm", "install"], File("pkg/pnpm_install.txt")),
        row(
            &["pnpm", "audit"],
            Inline(pnpm_audit),
        )
        .failing(File("pkg/pnpm_audit.json"), "minimist")
        .json(JsonFlag::Tool),
        row(&["pnpm", "outdated"], Inline("{}"))
            .failing(File("pkg/pnpm_outdated.json"), "express")
            .json(JsonFlag::Tool),
        row(&["yarn", "install"], File("pkg/yarn_install.txt")),
        row(
            &["yarn", "audit"],
            Inline(concat!(
    r#"{ "type": "auditSummary", "data": { "vulnerabilities": { "info": 0, "low": 0, "moderate": 0, "high": 0, "critical": 0 }, "dependencies": 145, "devDependencies": 21, "optionalDependencies": 0, "totalDependencies": 166 } }"#,
    "\n",
)),
        )
        .failing(File("pkg/yarn_audit.ndjson"), "minimist"),
        row(
            &["yarn", "outdated"],
            Inline(
                concat!(
    r#"{ "type": "table", "data": { "head": [ "Package", "Current", "Wanted", "Latest", "Workspace", "Package Type", "URL" ], "body": [] } }"#,
    "\n",
),
            ),
        )
        .failing(File("pkg/yarn_outdated.ndjson"), "typescript"),
    ]);
}

#[test]
fn a_failed_infra_tool_never_looks_like_a_success() {
    use Text::File;
    check(&[
        row(
            &["docker", "build", "."],
            File("infra/docker_build_buildkit.txt"),
        )
        .forwarded()
        .summary_never_shows(),
        row(&["docker", "ps"], File("infra/docker_ps.json"))
            .forwarded()
            .summary_never_shows(),
        row(
            &["terraform", "plan"],
            File("infra/terraform_plan_no_changes.txt"),
        )
        .forwarded()
        .summary_never_shows(),
        row(
            &["terraform", "apply"],
            File("infra/terraform_apply_ndjson.json"),
        )
        .forwarded()
        .summary_never_shows(),
        row(&["aws", "s3", "ls"], File("infra/aws_s3_ls.json"))
            .forwarded()
            .summary_never_shows(),
        row(
            &["curl", "http://127.0.0.1/"],
            File("infra/curl_json_array.txt"),
        )
        .forwarded()
        .summary_never_shows(),
        row(
            &["wget", "http://127.0.0.1/"],
            File("infra/wget_download.txt"),
        )
        .forwarded()
        .summary_never_shows(),
        row(
            &["kubectl", "get", "pods"],
            File("infra/kubectl_get_pods.json"),
        )
        .forwarded()
        .summary_never_shows(),
    ]);
}

#[test]
fn a_terraform_plan_with_changes_keeps_its_text_and_code() {
    let dir = TempDir::new().unwrap();
    let plan = Text::File("infra/terraform_plan_text.txt").read();
    common::make_stub(dir.path(), "terraform", &plan, "", 2);
    let mut cmd = common::skim_sandboxed_std(dir.path(), &common::skim_bin());
    cmd.args(["terraform", "plan", "-detailed-exitcode"])
        .env("PATH", common::stub_path(dir.path()));
    let output = common::run_bounded(cmd);
    assert_eq!(output.status.code(), Some(2));
    let stdout = String::from_utf8(output.stdout).unwrap();
    let after_legend = &plan[plan.find("Terraform will perform").unwrap()..];
    assert!(stdout.ends_with(after_legend), "{stdout}");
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
    let good = Text::File("test/pytest_pass.txt").read();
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

/// The limit of the coverage is a second cause next to a failed test. Newer
/// versions of pytest-cov print it in another form.
#[test]
fn a_pytest_coverage_limit_next_to_a_failed_test_shows_once() {
    let failing = Text::File("test/pytest_fail.txt").read();
    let summary = "=========================== short test summary info";
    for limit in [
        "FAIL Required test coverage of 90% not reached. Total coverage: 50.00%",
        "ERROR: Coverage failure: total of 50 is less than fail-under=90",
    ] {
        let coverage = failing.replace(
            summary,
            &format!(
                "_______________ coverage: platform darwin, python 3.12.1 _______________\n\n\
                 Name    Stmts   Miss  Cover\nsrc/a.py   10      5    50%\n{limit}\n{summary}"
            ),
        );
        for (stdout, stderr) in [(coverage, ""), (failing.clone(), limit)] {
            let (code, stdout, stderr) = run_fake(&["pytest"], &stdout, stderr, "exit 1");
            let shown = format!("{stdout}{stderr}");
            assert_eq!(code, Some(1));
            assert_eq!(shown.matches(limit).count(), 1, "{shown}");
            assert!(shown.contains("ZeroDivisionError"), "{shown}");
        }
    }
}

/// A run that passed keeps its warnings, and a failed test has one entry.
#[test]
fn a_pytest_run_with_warnings_keeps_them_on_a_pass() {
    let warnings = "=============================== warnings summary ===============================\n\
                    tests/test_math.py::test_add\n  \
                    /w/tests/test_math.py:3: DeprecationWarning: old call\n    old()\n\n\
                    -- Docs: https://docs.pytest.org/en/stable/how-to/capture-warnings.html\n";
    let good = format!(
        "============================= test session starts ==============================\n\
         platform darwin -- Python 3.12.1, pytest-8.0.0, pluggy-1.4.0\nrootdir: /w\n\
         collected 5 items\n\ntests/test_math.py .....                          [100%]\n\n\
         {warnings}======================== 5 passed, 2 warnings in 0.10s =========================\n"
    );
    let (code, stdout, _) = run_fake(&["pytest"], &good, "", "exit 0");
    assert_eq!(code, Some(0));
    // The view keeps each line of the warnings and their count.
    assert!(stdout.starts_with("pass: 5 fail: 0"), "{stdout}");
    let count = "5 passed, 2 warnings in 0.10s";
    for line in warnings.lines().chain([count]) {
        assert!(stdout.contains(line), "{line}: {stdout}");
    }

    let list = "=========================== short test summary info";
    let failing = Text::File("test/pytest_fail.txt")
        .read()
        .replace(list, &format!("{warnings}{list}"))
        .replace("1 failed in", "1 failed, 1 warning in");
    let (code, stdout, _) = run_fake(&["pytest"], &failing, "", "exit 1");
    assert_eq!(code, Some(1));
    assert!(stdout.starts_with("pass: 2 fail: 1"), "{stdout}");
    let entries = stdout.matches("FAIL: ").count();
    assert_eq!(entries, 1, "{stdout}");
    assert!(
        stdout.contains("tests/test_math.py::test_divide"),
        "{stdout}"
    );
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
    assert!(!SUCCESS.is_match(&stdout), "{shown}");
}

#[test]
fn a_failed_cargo_build_shows_an_error_without_a_code_next_to_a_warning() {
    let recorded = Text::File(CARGO_WARNINGS).read();
    let warnings: String = recorded
        .split_inclusive('\n')
        .filter(|line| line.contains("\"compiler-message\""))
        .collect();
    let finished = "{\"reason\":\"build-finished\",\"success\":false}\n";

    // The compiler reports the error.
    let text = "linking with cc failed";
    let error = format!(
        "{{\"reason\":\"compiler-message\",\"message\":{{\"rendered\":\"error: {text}\\n\",\
         \"level\":\"error\",\"message\":\"{text}\",\"code\":null,\"spans\":[],\"children\":[]}}}}\n"
    );
    let (code, stdout, _) = run_fake(
        &["cargo", "build"],
        &format!("{warnings}{error}{finished}"),
        "error: could not compile `a` (bin \"a\") due to 1 previous error\n",
        "exit 101",
    );
    assert_eq!(code, Some(101));
    assert!(stdout.contains("errors: 1"), "{stdout}");
    assert!(stdout.contains(text), "{stdout}");

    // Only cargo reports the error, on stderr.
    let cause = "error: failed to run custom build command for `b v0.1.0`";
    let (code, stdout, stderr) = run_fake(
        &["cargo", "build"],
        &format!("{warnings}{finished}"),
        &format!("{cause}\n"),
        "exit 101",
    );
    assert_eq!(code, Some(101));
    let shown = format!("{stdout}{stderr}");
    assert!(shown.contains(cause), "{shown}");
    assert!(!SUCCESS.is_match(&stdout), "{shown}");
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
    common::make_stub(dir.path(), "npm", "[]", &format!("{cause}\n"), 1);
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
    assert_eq!(output.status.code(), Some(1));
    assert!(shown.contains(cause), "{shown}");
    assert!(!shown.contains("OK 0 issues"), "{shown}");
}

/// One run of an npm script: (exit code, stdout, stderr). npm prints its header,
/// then `stdout`.
fn run_script(
    scripts: &serde_json::Value,
    stdout: &str,
    stderr: &str,
    code: i32,
) -> (Option<i32>, String, String) {
    let dir = TempDir::new().unwrap();
    let package = serde_json::json!({ "scripts": scripts });
    std::fs::write(dir.path().join("package.json"), package.to_string()).unwrap();
    let stdout = format!("\n> app@1.0.0 check\n> the command\n\n{stdout}");
    common::make_stub(dir.path(), "npm", &stdout, stderr, code);
    let mut cmd = common::skim_sandboxed_std(dir.path(), &common::skim_bin());
    cmd.args(["npm", "run", "check"])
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

/// The findings of ESLint, in its default format.
fn eslint_text(errors: usize, warnings: usize) -> String {
    let mut text = String::from("/w/src/a_file_with_a_long_name.ts\n");
    for (count, kind) in [(errors, "error"), (warnings, "warning")] {
        for line in 1..=count {
            text.push_str(&format!(
                "  {line}:7  {kind}  'value' is assigned a value but never used  no-unused-vars\n"
            ));
        }
    }
    let total = errors + warnings;
    text.push_str(&format!(
        "\n✖ {total} problems ({errors} errors, {warnings} warnings)\n\n"
    ));
    text
}

/// The parser of the first command does not know why the next one failed.
#[test]
fn a_failed_npm_script_with_more_than_one_command_shows_its_own_text() {
    let eslint = eslint_text(0, 3);
    let jest = "FAIL src/a.test.ts\n  ✕ divides (2 ms)\n\n  ● divides\n\n    \
                Expected: 0\n    Received: Infinity\n\nTests:       1 failed, 1 total\n";
    for scripts in [
        serde_json::json!({ "check": "eslint . && jest" }),
        serde_json::json!({ "check": "eslint .; jest" }),
        serde_json::json!({ "check": "eslint .", "postcheck": "jest" }),
    ] {
        let (code, stdout, stderr) = run_script(&scripts, &eslint, jest, 1);
        assert_eq!(code, Some(1), "{scripts}");
        assert!(stdout.contains(eslint.trim()), "{scripts}: {stdout}");
        assert!(stderr.contains(jest.trim()), "{scripts}: {stderr}");

        let (code, stdout, _) = run_script(&scripts, &format!("{eslint}{jest}"), "", 1);
        assert_eq!(code, Some(1), "{scripts}");
        assert!(stdout.contains(jest.trim()), "{scripts}: {stdout}");
        assert!(!FAILURE.is_match(&stdout), "{scripts}: {stdout}");
    }
}

/// Warnings alone do not fail ESLint. Its limit for warnings does, and ESLint
/// says so on stderr.
#[test]
fn the_limit_of_eslint_warnings_shows() {
    let limit = "ESLint found too many warnings (maximum: 0).";
    let report = r#"[{"filePath":"/w/a.ts","messages":[{"ruleId":"semi","severity":1,"message":"Missing semicolon.","line":1}],"errorCount":0,"warningCount":1}]"#;
    let argv = ["eslint", ".", "--max-warnings", "0"];
    let script = serde_json::json!({ "check": "eslint . --max-warnings 0" });
    let text = eslint_text(0, 9);
    for (own_text, (code, stdout, stderr)) in [
        (report, run_fake(&argv, report, limit, "exit 1")),
        (text.trim(), run_script(&script, &text, limit, 1)),
    ] {
        assert_eq!(code, Some(1));
        assert!(stdout.contains(own_text), "{stdout}");
        assert_eq!(stderr.matches(limit).count(), 1, "{stderr}");
        assert!(!FAILURE.is_match(&stdout), "{stdout}");
    }
}

/// Findings that the name of the linter or the code tells.
const GOLANGCI_KNOWN: &str = r#"{"Issues":[
{"FromLinter":"errcheck","Text":"Error return value of `os.Remove` is not checked","Severity":"","SourceLines":["\tos.Remove(p)"],"Pos":{"Filename":"pkg/cleanup.go","Offset":0,"Line":18,"Column":9}},
{"FromLinter":"unused","Text":"func `helper` is unused","Severity":"","SourceLines":["func helper() {"],"Pos":{"Filename":"cmd/main.go","Offset":0,"Line":42,"Column":6}}],"Report":{}}"#;
const MYPY_KNOWN: &str = r#"{"file": "src/main.py", "line": 10, "column": 5, "message": "Name \"user\" is not defined", "hint": null, "code": "name-defined", "severity": "error"}
{"file": "src/utils.py", "line": 3, "column": 1, "message": "Cannot find implementation or library stub for module named \"nonexistent\"", "hint": null, "code": "import-not-found", "severity": "error"}
"#;

/// The report holds each cause, so the reader gets the short summary, and the
/// stderr of the tool after it.
#[test]
fn a_failed_run_with_a_known_report_keeps_its_summary() {
    use Text::File;
    let tsc: String = (1..30)
        .map(|line| {
            format!("src/a.ts({line},5): error TS2322: Type 'A' is not assignable to type 'B'.\n")
        })
        .collect();
    // Without `-v`, go prints only the failed tests, and that is short enough.
    let passed: String = (0..20)
        .map(|i| format!("=== RUN   TestAdd{i}\n--- PASS: TestAdd{i} (0.00s)\n"))
        .collect();
    let go = format!(
        "{passed}=== RUN   TestDiv\n    div_test.go:10: expected 0, got 1\n\
         --- FAIL: TestDiv (0.00s)\nFAIL\nFAIL\texample.com/a\t0.105s\nFAIL\n"
    );
    // The text of a short run of pytest or swift is smaller than its summary.
    let passed: String = (0..60)
        .map(|i| format!("tests/test_{i}.py ..  [ 90%]\n"))
        .collect();
    let pytest = File("test/pytest_fail.txt").read().replace(
        "collected 3 items\n\n",
        &format!("collected 3 items\n\n{passed}"),
    );
    let passed: String = (0..60)
        .map(|i| format!("Test Case '-[MyTests.MyTests test{i}]' passed (0.001 seconds).\n"))
        .collect();
    let started = "Test Case '-[MyTests.MyTests testExample]' started.\n";
    let swift = File("test/swift_fail.txt")
        .read()
        .replace(started, &format!("{passed}{started}"))
        .replace("Executed 2 tests", "Executed 62 tests");
    let restored = "  Restored /path/to/MyProject.Tests.csproj (in 90 ms).\n".repeat(60);
    let dotnet = File("test/dotnet_fail.txt").read();
    let dotnet = format!("{restored}Results File: result.trx\n{dotnet}");
    // The result file that only the text of dotnet names.
    let result_file = "cat >result.trx <<'END'\n<TestRun><Results><UnitTestResult \
         testName=\"MyProject.Tests.CalculatorTests.Add_TwoPositiveNumbers_ReturnsSum\" \
         outcome=\"Failed\"><Output><ErrorInfo><Message>Assert.AreEqual failed.</Message>\
         </ErrorInfo></Output></UnitTestResult></Results><ResultSummary>\
         <Counters total=\"5\" passed=\"4\" failed=\"1\" /></ResultSummary></TestRun>\nEND";
    let cases: &[(&[&str], String, i32)] = &[
        (&["cargo", "test"], File("test/cargo_fail.json").read(), 101),
        (&["dotnet", "test"], dotnet, 1),
        (&["go", "test", "-v", "./..."], go, 1),
        (&["pytest"], pytest, 1),
        (&["swift", "test"], swift, 1),
        (&["cargo", "build"], File(CARGO_MIXED).read(), 101),
        (&["cargo", "check"], File(CARGO_MIXED).read(), 101),
        (&["cargo", "clippy"], File(CLIPPY_DENY).read(), 101),
        (&["tsc"], tsc, 2),
        (
            &["biome", "check"],
            File("lint/biome_check_fail.json").read(),
            1,
        ),
        (&["eslint", "."], File("lint/eslint_fail.json").read(), 1),
        (&["golangci-lint", "run"], GOLANGCI_KNOWN.to_string(), 1),
        (&["mypy", "."], MYPY_KNOWN.to_string(), 1),
        (&["oxlint"], File("lint/oxlint_fail.json").read(), 1),
        (&["rubocop"], File("lint/rubocop_fail.json").read(), 1),
        (&["ruff", "check"], File("lint/ruff_fail.json").read(), 1),
        (&["swiftlint"], File("lint/swiftlint_fail.json").read(), 2),
        (&["cargo", "audit"], File("pkg/cargo_audit.json").read(), 1),
        (&["npm", "audit"], File("pkg/npm_audit.json").read(), 1),
        (&["npm", "ls"], File("pkg/npm_ls.json").read(), 1),
        (
            &["npm", "outdated"],
            File("pkg/npm_outdated.json").read(),
            1,
        ),
        (&["pnpm", "audit"], File("pkg/pnpm_audit.json").read(), 1),
        (
            &["pnpm", "outdated"],
            File("pkg/pnpm_outdated.json").read(),
            1,
        ),
        (
            &["yarn", "outdated"],
            File("pkg/yarn_outdated.ndjson").read(),
            1,
        ),
    ];
    let mut faults = Vec::new();
    for (argv, report, exit) in cases {
        let end = format!("{result_file}\nexit {exit}");
        let (code, stdout, stderr) = run_fake(argv, report, WARNING, &end);
        assert_eq!(code, Some(*exit), "{argv:?}");
        let warnings = stderr.matches(WARNING).count();
        if !FAILURE.is_match(&stdout) || stdout.contains(WARNING) || warnings != 1 {
            let start: String = stdout.chars().take(160).collect();
            faults.push(format!("{argv:?}: {start:?}, stderr {stderr:?}"));
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n"));

    // skim adds no reporter to these tools, so a JSON report is what the reader
    // asked for. It stays.
    for (argv, report) in [
        (&["jest", "--json"][..], File("test/vitest_fail.json")),
        (
            &["playwright", "test", "--reporter=json"],
            File("test/playwright_fail.json"),
        ),
        (
            &["cypress", "run", "--reporter=json"],
            File("test/cypress_fail.json"),
        ),
    ] {
        let report = report.read();
        let (code, stdout, _) = run_fake(argv, &report, "", "exit 1");
        assert_eq!(code, Some(1), "{argv:?}");
        assert_eq!(stdout.trim_end(), report.trim_end(), "{argv:?}");
    }

    let script = serde_json::json!({ "check": "eslint ." });
    let (code, stdout, _) = run_script(&script, &eslint_text(9, 1), "", 1);
    assert_eq!(code, Some(1));
    assert!(
        stdout.starts_with("eslint 9 errors, 1 warnings"),
        "{stdout}"
    );
}

/// The stderr of a failed tool shows one time, on stderr, also if the answer is the
/// stdout of the tool: its text, or its JSON report.
#[test]
fn the_stderr_of_a_failed_run_shows_once_next_to_each_form_of_answer() {
    use Text::{File, Inline};
    let audit = File("pkg/npm_audit.json");
    let cases: &[(&[&str], Text)] = &[
        // The parser does not know why the run failed.
        (&["pytest"], File("test/pytest_pass.txt")),
        (&["go", "test", "./..."], File("test/go_test_pass.json")),
        (&["make", "all"], File("build/make_errors.txt")),
        (&["eslint", "."], File("lint/eslint_pass.json")),
        (&["npm", "install"], File("pkg/npm_install.json")),
        // The text of the tool is shorter than a summary.
        (
            &["pytest"],
            Inline("FAILED a.py::t - x\n1 failed in 0.1s\n"),
        ),
        (&["tsc"], Inline("a.ts(1,1): error TS1: x\n")),
        (&["make", "all"], Inline("")),
        // The reader asked for JSON.
        (&["eslint", ".", "--json"], File("lint/eslint_fail.json")),
        (&["npm", "audit", "--json"], audit),
    ];
    let mut faults = Vec::new();
    for (argv, report) in cases {
        let (code, stdout, stderr) = run_fake(argv, &report.read(), WARNING, "exit 1");
        let counts = (
            stdout.matches(WARNING.trim()).count(),
            stderr.matches(WARNING.trim()).count(),
        );
        if code != Some(1) || counts != (0, 1) {
            faults.push(format!("{argv:?}: exit code {code:?}, counts {counts:?}"));
        }
    }
    assert!(faults.is_empty(), "{}", faults.join("\n"));
}

/// The report and the exit code do not agree, so the reader gets the output of the tool,
/// its text or its JSON report, with no hint and no failure context.
#[test]
fn a_run_that_passes_never_gets_a_summary_of_a_failure() {
    use Text::{File, Inline};
    let cases: &[(&[&str], Text, &str)] = &[
        (&["cargo", "test"], File("test/cargo_fail.json"), "test_b"),
        (
            &["go", "test", "./..."],
            File("test/go_test_fail.json"),
            "div_test.go:10: expected 0, got 1",
        ),
        (
            &["go", "test", "-v", "./..."],
            Inline(
                "=== RUN   TestLog\n--- FAIL: TestInner (0.00s)\n--- PASS: TestLog (0.00s)\nPASS\nok  \ta\t0.1s\n",
            ),
            "--- FAIL: TestInner",
        ),
        (
            &["pytest"],
            File("test/pytest_fail.txt"),
            "2 passed, 1 failed in 0.15s",
        ),
        (
            &["vitest", "run", "--reporter=json"],
            File("test/vitest_fail.json"),
            "numFailedTests",
        ),
        (
            &["playwright", "test"],
            File("test/playwright_fail.json"),
            "\"unexpected\":1",
        ),
        (
            &["cypress", "run"],
            File("test/cypress_fail.json"),
            "\"stats\"",
        ),
        (
            &["dotnet", "test"],
            File("test/dotnet_fail.txt"),
            "Failed!  - ",
        ),
        (
            &["swift", "test"],
            File("test/swift_fail.txt"),
            "Test Suite 'All tests' failed",
        ),
        (&["make"], File("build/make_errors.txt"), "'foo' undeclared"),
        (
            &["tsc"],
            Inline(
                "src/a.ts(10,5): error TS2322: Type 'string' is not assignable to type 'number'.\n  Types are incompatible.\n",
            ),
            "Types are incompatible.",
        ),
    ];
    for (argv, report, part) in cases {
        let (code, stdout, stderr) = run_fake(argv, &report.read(), "", "exit 0");
        let start: String = stdout.chars().take(300).collect();
        assert_eq!(code, Some(0), "{argv:?}: {start}");
        assert!(stdout.contains(part), "{argv:?}: {start}");
        assert!(!FAILURE.is_match(&stdout), "{argv:?}: {start}");
        assert!(!stdout.contains("failure context"), "{argv:?}: {start}");
        assert!(!stderr.contains("compressed output"), "{argv:?}: {stderr}");
    }
}

/// `swift test --parallel` prints no totals for the XCTest tests that pass, so
/// the totals of Swift Testing are not the whole result.
#[test]
fn a_parallel_swift_run_shows_its_own_text() {
    for (report, code) in [
        ("test/swift_parallel_pass.txt", 0),
        ("test/swift_parallel_fail.txt", 1),
    ] {
        let report = Text::File(report).read();
        let argv = &["swift", "test", "--parallel"];
        let (shown, stdout, _) = run_fake(argv, &report, "", &format!("exit {code}"));
        assert_eq!(shown, Some(code));
        assert_eq!(stdout.trim_end(), report.trim_end());
    }
}

/// An XCTest class stops the process, and then a test of Swift Testing fails.
#[test]
fn a_swift_crash_next_to_a_failed_test_shows() {
    let report = Text::File("test/swift_crash_fail.txt").read();
    // Many tests, so that the crash is not near the end of the output.
    let passed: String = (0..150)
        .map(|n| format!("✔ Test t{n}() passed after 0.001 seconds.\n"))
        .collect();
    let report = report
        .replace(
            "✔ Test good() passed",
            &format!("{passed}✔ Test good() passed"),
        )
        .replace("Test run with 2 tests", "Test run with 152 tests");
    let (code, stdout, _) = run_fake(&["swift", "test"], &report, "", "exit 1");
    assert_eq!(code, Some(1));
    assert!(stdout.contains("Fatal error: boom"), "no crash line");
    assert!(!FAILURE.is_match(&stdout), "a summary without the crash");
}

/// Both streams go to one pipe, so their order shows. A harness can cut the end
/// of a large output, so the notice comes first.
#[test]
fn the_notice_about_a_signal_comes_once_and_before_the_output() {
    let notice = "killed by signal; output may be partial";
    let remedy = "SKIM_PASSTHROUGH=1 for full output";
    // The remedy is named only if it works: not if the reader used it already.
    let cases: &[(&[&str], &str, bool)] = &[
        (&["go", "test", "./..."], "", true),
        (&["pytest"], "", true),
        (&["vitest", "run"], "", true),
        (&["cargo", "test"], "", true),
        (&["make"], "", true),
        (&["eslint", "."], "", true),
        (&["vitest", "run"], "SKIM_PASSTHROUGH=1", false),
        (&["pytest"], "SKIM_PASSTHROUGH=1", false),
        (&["eslint", "."], "SKIM_PASSTHROUGH=1", false),
        (&["make"], "SKIM_PASSTHROUGH=1", false),
    ];
    for (argv, passthrough, has_remedy) in cases {
        let dir = TempDir::new().unwrap();
        common::write_stub_script(
            dir.path(),
            argv[0],
            "#!/bin/sh\necho some text\nkill -9 $$\n",
        );
        let script = format!(
            "#!/bin/sh\nexec env {passthrough} '{}' {} 2>&1\n",
            common::skim_bin().display(),
            argv.join(" "),
        );
        common::write_stub_script(dir.path(), "both-streams", &script);
        let mut cmd = common::skim_sandboxed_std(dir.path(), &dir.path().join("both-streams"));
        cmd.env("PATH", common::stub_path(dir.path()))
            .env("SKIM_DISABLE_ANALYTICS", "1");
        let output = common::run_bounded(cmd);
        let shown = String::from_utf8(output.stdout).unwrap();
        assert_eq!(output.status.code(), Some(1), "{argv:?}: {shown}");
        assert_eq!(shown.matches(notice).count(), 1, "{argv:?}: {shown}");
        assert_eq!(shown.contains(remedy), *has_remedy, "{argv:?}: {shown}");
        assert!(shown.contains("some text"), "{argv:?}: {shown}");
        // `SKIM_PASSTHROUGH=1` streams the text of the tool, so skim knows the end
        // of the tool only after the text.
        let streamed = !passthrough.is_empty();
        let first = shown.find(notice) < shown.find("some text");
        assert_eq!(first, !streamed, "{argv:?}: {shown}");
    }
}
