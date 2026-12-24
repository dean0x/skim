//! Go test parser with three-tier degradation (#49)
//!
//! Parses `go test -json` NDJSON output (Tier 1), falls back to regex
//! on `--- PASS/FAIL/SKIP` lines (Tier 2), and passes through raw output
//! when nothing can be parsed (Tier 3).

use std::collections::{BTreeMap, HashMap};
use std::process::ExitCode;
use std::sync::LazyLock;
use std::time::Duration;

use regex::Regex;

use crate::cmd::execution::{
    ExitSource, OutputFormat, StdoutStatus, emit_raw_passthrough_exact, emit_signal_notice_if_due,
    hidden_warnings_notice, pipe_closed_exit, raw_unless_failure_is_shown, stream_passthrough_raw,
    write_to_stderr,
};
use crate::output::canonical::{ReportsFailure, TestEntry, TestOutcome, TestResult, TestSummary};
use crate::output::{ParseResult, escape_text};
use crate::runner::{CommandOutput, CommandRunner};

use super::shared::{self, TestKind, View, piped_text_failed, try_read_stdin};

/// What to do when the `go` binary is not found.
const INSTALL_HINT: &str = "install Go from https://go.dev/dl/";

// ============================================================================
// Public entry point
// ============================================================================

/// Execute `go test` with the given args and parse the output.
///
/// Injects `-json` if the user hasn't already set `-json` or `-v`,
/// then runs the command through [`CommandRunner`] and parses output
/// via three-tier degradation. A benchmark run or a list prints the text of go
/// itself ([`asks_for_benchmarks_or_list`]).
pub(crate) fn run(
    args: &[String],
    show_stats: bool,
    rec: crate::analytics::RecordingContext<'_>,
) -> anyhow::Result<ExitCode> {
    let stream_typed = || {
        let go_args: Vec<String> = std::iter::once("test".to_string())
            .chain(args.iter().cloned())
            .collect();
        stream_passthrough_raw("go", &go_args, &[], INSTALL_HINT)
    };
    if asks_for_benchmarks_or_list(args) {
        return stream_typed();
    }
    if crate::cmd::is_passthrough_mode() {
        return shared::run_passthrough(args, stream_typed);
    }

    let (text, stderr, exit_source, duration) = if let Some(raw) = try_read_stdin(args)? {
        (raw, String::new(), ExitSource::Stdin, Duration::ZERO)
    } else {
        // Build `go test [args...]`, with `-json` unless the user already set
        // `-json` or `-v`.
        //
        // Go flags use `-flag=false` to explicitly disable a flag, so we use
        // go-specific detection that treats `-v=false` as NOT having `-v`.
        let go_args = build_go_args(args);
        let go_args_ref: Vec<&str> = go_args.iter().map(String::as_str).collect();
        let output = run_go(&go_args_ref)?;
        let exit_source = ExitSource::Process(output.exit_code);
        let text = shared::text_to_parse(&output);
        (text, output.stderr, exit_source, output.duration)
    };
    let spawned = matches!(exit_source, ExitSource::Process(_));
    emit_signal_notice_if_due(true, "go", exit_source);

    let in_folder = !names_a_package(args);
    let events = read_events(&text, in_folder);
    // What the reader gets in place of a summary. The events are a format that
    // skim asked for, so they go out as the text of plain `go test`.
    let raw: &str = match &events {
        Some(run) if !(spawned && go_has_flag(args, "-json")) => &run.text,
        _ => &text,
    };

    // The failure context: the part that the summary of a failed run does not hold.
    let rest = match &events {
        Some(run) => run.unexplained.clone(),
        None => without_passed_tests(&text),
    };
    let parsed = match parse(&text) {
        ParseResult::Passthrough(_) => ParseResult::Passthrough(raw.to_string()),
        parsed => parsed.map(|report| {
            let proof = match &events {
                Some(run) => run.has_each_failure_in(&report.summary),
                None => fail_lines(&rest) == report.summary.fail,
            };
            report.complete_if(proof)
        }),
    };
    // Piped text that is not go output says nothing about the run, so it is no
    // success.
    let failed = exit_source.failed(|| {
        parsed.is_passthrough()
            || events.as_ref().is_some_and(|run| run.failed)
            || piped_text_failed(&parsed, TestKind::Go, raw)
    });

    // A package that does not compile has no test, so the counts alone read as
    // a success.
    let mut result = raw_unless_failure_is_shown(parsed, failed, || raw.to_string());
    let coverage = match &events {
        _ if failed => String::new(),
        Some(run) => coverage_lines(&run.text, run.folder_coverage.as_deref()),
        None => {
            let own = coverage_of_folder(text.lines()).filter(|_| in_folder);
            coverage_lines(&text, own)
        }
    };
    result = result.map(|report| report.with_lines(&coverage));

    let code = exit_source.code(failed);
    let notice = if failed {
        Some(crate::output::compressed_output_hint(code.into()))
    } else {
        // The text of go holds these warnings. A summary has only counts.
        let stderr = crate::output::strip_ansi_cow(&stderr);
        hidden_warnings_notice("go", OutputFormat::Text, &stderr, result.content())
    };
    let context = Some(rest.trim_end()).filter(|rest| failed && !rest.is_empty());
    let view = View::new(result.content(), notice, context);
    // The text of plain `go test` does not name the skipped tests of a run that
    // passed, so there the summary with their count stays, also if it is longer. With
    // coverage lines the shorter text wins.
    let only_summary_counts_skips = !failed
        && coverage.is_empty()
        && matches!(&result, ParseResult::Full(report) if report.summary.skip > 0);
    if spawned
        && (events.is_some() || failed)
        && !only_summary_counts_skips
        && !view.is_smaller_than(raw)
    {
        result = ParseResult::Passthrough(raw.to_string());
    }

    let _ = result.emit_markers(&mut std::io::stderr().lock());
    let status = if result.is_passthrough() {
        emit_raw_passthrough_exact(raw)?.1
    } else {
        view.write()?
    };
    if status == StdoutStatus::PipeClosed
        || (failed && write_to_stderr(&stderr)? == StdoutStatus::PipeClosed)
    {
        return Ok(pipe_closed_exit());
    }

    if show_stats {
        let (orig, comp) = crate::tokens::count_token_pair(raw, result.content());
        crate::process::report_token_stats(orig, comp, "");
    }

    // Record analytics (fire-and-forget, non-blocking).
    crate::analytics::try_record_command(
        rec.with_tier(result.tier_name()),
        raw.to_string(),
        result.content().to_string(),
        crate::cmd::format_analytics_label("test", "go", &args.join(" ")),
        duration,
    );

    Ok(ExitCode::from(code))
}

/// A line that go prints and that never tells a cause: the start or the stop of a
/// test, and a test or a package that did not fail. A test can print a line with the
/// same first word and another text.
static RE_NO_CAUSE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^\s*(?:=== (?:RUN|PAUSE|CONT|NAME)(?: +\S+)?|--- (?:PASS|SKIP): \S+ \([\d.]+s\)|",
        r"PASS|ok  \t.*|\?   \t.*)\s*$",
    ))
    .expect("valid regex")
});

/// A text report without the lines that never tell a cause.
fn without_passed_tests(text: &str) -> String {
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !RE_NO_CAUSE.is_match(line) && !RE_COVERAGE.is_match(line))
        .collect();
    lines.join("\n")
}

/// A coverage that go prints: alone in its line, or in the last line of a package that
/// passed or has no test. Group 1 is that package. After ` in ` go prints the patterns of
/// `-coverpkg`, with a comma between two of them.
static RE_COVERAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:(?:ok  )?\t(\S+)\t.*\t)?",
        r"(coverage: (?:[\d.]+% of statements|\[no statements\])",
        r"(?: in [^\s\p{Cc}]+(?:, [^\s\p{Cc}]+)*)?(?: \[no tests to run\])?)\s*$",
    ))
    .expect("valid regex")
});

/// The line with only the coverage. Without a package argument, go prints it after `PASS`,
/// and the `ok` line has no coverage. A test can print such a line at another place.
fn coverage_of_folder<'a>(lines: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let mut after_pass = false;
    lines
        .filter(|line| {
            let is_next = std::mem::replace(&mut after_pass, line.trim_end().ends_with("PASS"));
            let found = RE_COVERAGE.captures(line).filter(|_| is_next);
            found.is_some_and(|found| found.get(1).is_none())
        })
        .last()
}

/// The coverage of each package of a run that passed, one line for each package.
/// `of_folder` is the coverage from [`coverage_of_folder`]: go prints that form only in a
/// run of one package.
fn coverage_lines(text: &str, of_folder: Option<&str>) -> String {
    let line = |package: &str, coverage: &str| {
        let (package, coverage) = (escape_text(package), escape_text(coverage.trim_end()));
        format!("{package}\t{coverage}")
    };
    let mut lines: Vec<String> = text
        .lines()
        .filter_map(|text| RE_COVERAGE.captures(text))
        .filter_map(|found| Some(line(found.get(1)?.as_str(), found.get(2)?.as_str())))
        .collect();
    let mut passed = text
        .lines()
        .filter_map(|text| text.strip_prefix("ok  \t")?.split('\t').next());
    if let (Some(coverage), Some(package), None) = (of_folder, passed.next(), passed.next())
        && lines.is_empty()
    {
        lines.push(line(package, coverage));
    }
    lines.join("\n")
}

/// The number of tests that a text report shows as failed.
fn fail_lines(text: &str) -> usize {
    text.lines()
        .filter(|line| line.contains("--- FAIL: "))
        .count()
}

/// The lines that go prints for a package because one of its tests failed.
static RE_FAILED_PACKAGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:FAIL(?:\t\S+\t[\d.]+s)?|exit status 1)\s*$").expect("valid regex")
});

// ============================================================================
// The events of `-json` as the text of plain `go test`
// ============================================================================

/// One event of `go test -json`.
#[derive(serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Event {
    action: String,
    #[serde(default)]
    package: String,
    test: Option<String>,
    #[serde(default)]
    output: String,
}

/// A `-json` run as text.
#[derive(Default)]
struct EventRun {
    /// What plain `go test` prints, without its last `FAIL` line. A test that did not
    /// end also has its `=== RUN` line.
    text: String,
    /// The part of `text` that no failed test explains: compiler output, what the
    /// other tests printed, and packages that failed without a failed test.
    unexplained: String,
    /// Whether a build or a package failed.
    failed: bool,
    /// The number of failed results.
    failed_tests: usize,
    /// Whether a test has more than one result (`-count=2`). An entry of the summary
    /// has a place for one result.
    reran: bool,
    /// The line from [`coverage_of_folder`].
    folder_coverage: Option<String>,
}

impl EventRun {
    /// Add a text that no failed test explains.
    fn push(&mut self, text: &str) {
        self.text.push_str(text);
        self.unexplained.push_str(text);
    }

    /// Whether a summary with these counts has an entry for each failure that
    /// `unexplained` does not show.
    fn has_each_failure_in(&self, summary: &TestSummary) -> bool {
        !self.reran && self.failed_tests == summary.fail
    }
}

/// The output of one package until its last event.
#[derive(Default)]
struct PackageRun {
    /// Each output with its test, if it has one, and the number of results that the
    /// test had at that time.
    output: Vec<(Option<(String, usize)>, String)>,
    /// The results of each test, in order. `true` for a failure, `false` for a test
    /// that passed or was skipped.
    results: HashMap<String, Vec<bool>>,
}

/// A line of `t.Log`. Plain `go test` does not print it for a test that passed.
static LOG_LINE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^\s{4,}\S+\.go:\d+: ").expect("valid regex"));

impl PackageRun {
    /// Add the text of a package that passed: its last line, and in a run without a package
    /// argument the coverage before it.
    fn passed(&self, run: &mut EventRun, in_folder: bool) {
        if in_folder {
            let own = self.output.iter().filter(|(test, _)| test.is_none());
            let coverage = coverage_of_folder(own.map(|(_, text)| text.as_str()));
            run.text.push_str(coverage.unwrap_or_default());
            run.folder_coverage = coverage.map(String::from);
        }
        for (test, text) in &self.output {
            let found = RE_COVERAGE.captures(text).filter(|_| test.is_none());
            if found.is_some_and(|found| found.get(1).is_some())
                || text.starts_with("ok  \t")
                || text.starts_with("?   \t")
            {
                run.text.push_str(text);
            }
        }
    }

    /// Add the text of a package that failed or has no last event.
    ///
    /// Go gives a text to the test that printed last. So the panic of a goroutine can
    /// be a text of a test that passed, and only a failed test explains its text.
    fn failed(&self, run: &mut EventRun) {
        let has_failed_test = self.results.values().flatten().any(|failed| *failed);
        for (test, text) in &self.output {
            let result = test
                .as_ref()
                .and_then(|(name, at)| self.results.get(name)?.get(*at));
            let did_not_end = test.is_some() && result.is_none();
            let shown = if RE_NO_CAUSE.is_match(text) {
                did_not_end && text.trim_start().starts_with("=== RUN ")
            } else {
                result != Some(&false) || !LOG_LINE_RE.is_match(text)
            };
            let explained = match result {
                Some(failed) => *failed,
                None => {
                    let of_package = RE_FAILED_PACKAGE.is_match(text) || RE_COVERAGE.is_match(text);
                    test.is_none() && has_failed_test && of_package
                }
            };
            match (shown, explained) {
                (false, _) => {}
                (true, true) => run.text.push_str(text),
                (true, false) => run.push(text),
            }
        }
    }
}

/// Read the events of a `-json` run. `None` when the output has no event.
///
/// Events of packages that run at the same time are mixed, and plain `go test`
/// prints one package at a time. So the text of a package goes out at its last
/// event. `in_folder` says that the command has no package argument.
fn read_events(output: &str, in_folder: bool) -> Option<EventRun> {
    let mut run = EventRun::default();
    let mut found = false;
    let mut open: BTreeMap<String, PackageRun> = BTreeMap::new();

    for line in output.lines() {
        let Ok(event) = serde_json::from_str::<Event>(line.trim()) else {
            // Not an event: go printed it as text (older versions do that with
            // compiler errors).
            if !line.trim().is_empty() {
                run.push(&format!("{line}\n"));
            }
            continue;
        };
        found = true;
        match (event.action.as_str(), event.test) {
            ("build-output", _) => run.push(&event.output),
            ("build-fail", _) => run.failed = true,
            ("output", test) => {
                let package = open.entry(event.package).or_default();
                let test = test.map(|name| {
                    let results = package.results.get(&name).map_or(0, Vec::len);
                    (name, results)
                });
                package.output.push((test, event.output));
            }
            (action @ ("pass" | "skip" | "fail"), Some(test)) => {
                let package = open.entry(event.package).or_default();
                let results = package.results.entry(test).or_default();
                results.push(action == "fail");
                run.reran |= results.len() > 1;
                run.failed_tests += usize::from(action == "fail");
            }
            ("pass" | "skip", None) => {
                if let Some(package) = open.remove(&event.package) {
                    package.passed(&mut run, in_folder);
                }
            }
            ("fail", None) => {
                run.failed = true;
                if let Some(package) = open.remove(&event.package) {
                    package.failed(&mut run);
                }
            }
            ("start" | "run" | "pause" | "cont" | "bench" | "attr" | "artifacts", _) => {}
            // An event that skim does not know.
            _ => run.push(&format!("{line}\n")),
        }
    }
    for package in open.values() {
        package.failed(&mut run);
    }
    found.then_some(run)
}

// ============================================================================
// Command preparation and execution
// ============================================================================

/// The arguments that `go test` reads. It gives `-args`, `--args` or `--` and all
/// arguments after it to the test binary.
fn own_args(user_args: &[String]) -> &[String] {
    let mut parts = user_args.split(|arg| matches!(arg.as_str(), "-args" | "--args" | "--"));
    parts.next().unwrap_or_default()
}

/// The flags of `go test` that take a value. [`asks_for_benchmarks_or_list`] knows the
/// two others.
const VALUE_FLAGS: &[&str] = &[
    "C",
    "asmflags",
    "benchtime",
    "blockprofile",
    "blockprofilerate",
    "buildmode",
    "compiler",
    "count",
    "covermode",
    "coverpkg",
    "coverprofile",
    "cpu",
    "cpuprofile",
    "exec",
    "fuzz",
    "fuzzminimizetime",
    "fuzztime",
    "gccgoflags",
    "gcflags",
    "installsuffix",
    "ldflags",
    "memprofile",
    "memprofilerate",
    "mod",
    "modfile",
    "mutexprofile",
    "mutexprofilefraction",
    "o",
    "outputdir",
    "overlay",
    "p",
    "parallel",
    "pgo",
    "pkgdir",
    "run",
    "shuffle",
    "skip",
    "tags",
    "timeout",
    "toolexec",
    "trace",
    "vet",
];

/// Whether the command names a package. Then the coverage is in the `ok` line of go.
///
/// A word after a flag that skim does not know counts as a package: in doubt, a line that
/// a test prints does not show as the coverage of go.
fn names_a_package(args: &[String]) -> bool {
    let mut is_value = false;
    own_args(args).iter().any(|arg| {
        if std::mem::take(&mut is_value) {
            return false;
        }
        let name = arg.trim_start_matches('-');
        let name = name.strip_prefix("test.").unwrap_or(name);
        is_value = arg.starts_with('-') && VALUE_FLAGS.contains(&name);
        !arg.starts_with('-')
    })
}

/// Build the final argument list for `go test`, with `-json` after the arguments
/// that go reads unless the user already set `-json` or `-v`.
///
/// Prepends `"test"` so the returned slice can be passed directly to
/// `CommandRunner::run("go", ...)`.
fn build_go_args(user_args: &[String]) -> Vec<String> {
    let mut go_args: Vec<String> = std::iter::once("test".to_string())
        .chain(user_args.iter().cloned())
        .collect();

    if !go_has_flag(user_args, "-json") && !go_has_flag(user_args, "-v") {
        go_args.insert(1 + own_args(user_args).len(), "-json".to_string());
    }

    go_args
}

/// Execute `go test` with the given arguments.
///
/// Returns a user-facing hint when the `go` binary is not found, so the agent
/// can immediately suggest the install path instead of a raw OS error.
fn run_go(args: &[&str]) -> anyhow::Result<CommandOutput> {
    CommandRunner::new().run("go", args).map_err(|e| {
        if crate::runner::is_spawn_error(&e) {
            anyhow::anyhow!("{e}\nHint: {INSTALL_HINT}")
        } else {
            e
        }
    })
}

// ============================================================================
// Flag detection
// ============================================================================

/// Go-specific flag detection that respects `-flag=false` semantics.
///
/// Unlike the shared `crate::cmd::user_has_flag`, Go CLI flags use
/// `-flag=false` to explicitly disable a boolean flag. This function
/// treats `-v=false` as the flag NOT being set, which is required for
/// correct `-json` injection logic. The shared version does not handle
/// this because `=false` is not a convention outside Go tooling.
///
/// Only the arguments that go reads count ([`own_args`]).
fn go_has_flag(args: &[String], flag: &str) -> bool {
    let prefix = format!("{flag}=");
    own_args(args).iter().any(|a| {
        if a == flag {
            return true;
        }
        if let Some(value) = a.strip_prefix(&prefix) {
            // -v=false means the flag is NOT set
            return value != "false";
        }
        false
    })
}

/// Whether the user asks for benchmarks or for the list of the tests.
///
/// The counts of a summary do not hold the lines of such a run. Go reads both flags
/// with one or two dashes, with or without `test.` before the name.
///
/// Only the arguments that go reads count ([`own_args`]).
fn asks_for_benchmarks_or_list(args: &[String]) -> bool {
    own_args(args)
        .iter()
        .filter(|arg| arg.starts_with('-'))
        .any(|arg| {
            let name = arg.trim_start_matches('-').split('=').next();
            matches!(name, Some("bench" | "test.bench" | "list" | "test.list"))
        })
}

// ============================================================================
// Three-tier parser
// ============================================================================

/// Parse go test output through three-tier degradation.
///
/// - Tier 1: NDJSON (`go test -json`) → `ParseResult::Full`
/// - Tier 2: Regex fallback on `--- PASS/FAIL/SKIP` lines → `ParseResult::Degraded`
/// - Tier 3: Raw passthrough → `ParseResult::Passthrough`
fn parse(output: &str) -> ParseResult<TestResult> {
    // Tier 1: Try NDJSON parsing
    if let Some(result) = try_parse_ndjson(output) {
        return ParseResult::Full(result);
    }

    // Tier 2: Regex fallback
    if let Some(result) = try_parse_regex(output) {
        return ParseResult::Degraded(
            result,
            vec!["go test: JSON parse failed, using regex".to_string()],
        );
    }

    // Tier 3: Passthrough
    ParseResult::Passthrough(output.to_string())
}

// ============================================================================
// Tier 1: NDJSON parser
// ============================================================================

/// Parse NDJSON output from `go test -json`.
///
/// Each line is a JSON object with Action, Package, Test (optional),
/// Output (optional), and Elapsed (optional) fields. We track test
/// outcomes by (Package, Test) key and collect output for failed tests. A test
/// that failed one time counts as failed, also if it passes later.
fn try_parse_ndjson(output: &str) -> Option<TestResult> {
    let mut test_outcomes: HashMap<String, TestOutcome> = HashMap::new();
    let mut test_outputs: HashMap<String, Vec<String>> = HashMap::new();
    let mut package_elapsed: HashMap<String, f64> = HashMap::new();
    let mut found_any_event = false;

    for line in output.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }

        let event: serde_json::Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => continue,
        };

        let action = match event.get("Action").and_then(|v| v.as_str()) {
            Some(a) => a,
            None => continue,
        };

        let package = event.get("Package").and_then(|v| v.as_str()).unwrap_or("");

        let test_name = event.get("Test").and_then(|v| v.as_str());

        // Only track test-level events (not package-level) for test entries
        if let Some(name) = test_name {
            let key = format!("{package}::{name}");

            match action {
                "pass" | "fail" | "skip" => {
                    found_any_event = true;
                    let result = match action {
                        "pass" => TestOutcome::Pass,
                        "fail" => TestOutcome::Fail,
                        _ => TestOutcome::Skip,
                    };
                    let outcome = test_outcomes.entry(key).or_insert(result);
                    if *outcome != TestOutcome::Fail {
                        *outcome = result;
                    }
                }
                "output" => {
                    // Output is bounded by CommandRunner's 64 MiB cap on total
                    // process output. Within that, per-test accumulation is acceptable.
                    if let Some(text) = event.get("Output").and_then(|v| v.as_str()) {
                        test_outputs.entry(key).or_default().push(text.to_string());
                    }
                }
                // "run", "pause", "cont", "bench" — ignore
                _ => {}
            }
        } else {
            // Package-level events — track elapsed for duration
            if let Some(elapsed) = event.get("Elapsed").and_then(|v| v.as_f64()) {
                if matches!(action, "pass" | "fail") {
                    found_any_event = true;
                    package_elapsed.insert(package.to_string(), elapsed);
                }
            } else if matches!(action, "pass" | "fail") {
                found_any_event = true;
            }
        }
    }

    if !found_any_event {
        return None;
    }

    // Build test entries
    let mut entries: Vec<TestEntry> = Vec::new();
    let mut pass_count: usize = 0;
    let mut fail_count: usize = 0;
    let mut skip_count: usize = 0;

    // Sort keys for deterministic output
    let mut keys: Vec<String> = test_outcomes.keys().cloned().collect();
    keys.sort();

    for key in &keys {
        let outcome = *test_outcomes.get(key).unwrap();
        let detail = if outcome == TestOutcome::Fail {
            // Collect output lines for failed tests, trimming trailing whitespace
            test_outputs.get(key).map(|lines| {
                lines
                    .iter()
                    .map(|l| l.trim_end().to_string())
                    .filter(|l| !l.is_empty() && !RE_NO_CAUSE.is_match(l))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
        } else {
            None
        };

        match outcome {
            TestOutcome::Pass => pass_count += 1,
            TestOutcome::Fail => fail_count += 1,
            TestOutcome::Skip => skip_count += 1,
        }

        entries.push(TestEntry {
            name: key.clone(),
            outcome,
            detail,
        });
    }

    // Compute total duration from package elapsed times
    let total_elapsed_secs: f64 = package_elapsed.values().sum();
    let duration_ms = if total_elapsed_secs > 0.0 {
        Some((total_elapsed_secs * 1000.0) as u64)
    } else {
        None
    };

    let summary = TestSummary {
        pass: pass_count,
        fail: fail_count,
        skip: skip_count,
        duration_ms,
    };

    Some(TestResult::new(summary, entries))
}

// ============================================================================
// Tier 2: Regex fallback
// ============================================================================

/// Matches `--- PASS/FAIL/SKIP: TestName` lines in go test verbose output.
static TEST_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"---\s+(PASS|FAIL|SKIP):\s+(\S+)").unwrap());

/// Matches `ok  package/name  0.123s` summary lines.
static SUMMARY_OK_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"ok\s+(\S+)\s+([\d.]+)s").unwrap());

/// Parse go test output using regex patterns on `--- PASS/FAIL/SKIP` lines.
///
/// Falls back from NDJSON when the output is plain text (e.g., user ran
/// `go test` without `-json`, or piped non-JSON input).
///
/// Known limitations compared to Tier 1:
/// - Test names are not package-prefixed because `--- PASS/FAIL/SKIP` lines
///   do not include package info. Package is extracted from `ok` summary lines
///   when available and prepended.
/// - Failure details are not collected. Tier 2 cannot reliably extract failure
///   output from plain text.
fn try_parse_regex(output: &str) -> Option<TestResult> {
    let mut entries: Vec<TestEntry> = Vec::new();
    let mut pass_count: usize = 0;
    let mut fail_count: usize = 0;
    let mut skip_count: usize = 0;
    let mut total_duration_secs: f64 = 0.0;
    // Extract package name from `ok` summary lines for prefixing test names.
    let mut package_name: Option<String> = None;

    for line in output.lines() {
        if let Some(caps) = TEST_RE.captures(line) {
            let outcome_str = caps.get(1).unwrap().as_str();
            let name = caps.get(2).unwrap().as_str().to_string();

            let outcome = match outcome_str {
                "PASS" => {
                    pass_count += 1;
                    TestOutcome::Pass
                }
                "FAIL" => {
                    fail_count += 1;
                    TestOutcome::Fail
                }
                "SKIP" => {
                    skip_count += 1;
                    TestOutcome::Skip
                }
                _ => continue,
            };

            entries.push(TestEntry {
                name,
                outcome,
                // Tier 2 cannot reliably extract failure details from plain text.
                detail: None,
            });
        }

        // Extract duration and package name from summary line
        if let Some(caps) = SUMMARY_OK_RE.captures(line) {
            if package_name.is_none() {
                package_name = Some(caps.get(1).unwrap().as_str().to_string());
            }
            if let Ok(secs) = caps.get(2).unwrap().as_str().parse::<f64>() {
                total_duration_secs += secs;
            }
        }
    }

    if entries.is_empty() {
        return None;
    }

    // Prefix test names with package when available (matching Tier 1 format).
    if let Some(ref pkg) = package_name {
        for entry in &mut entries {
            entry.name = format!("{pkg}::{}", entry.name);
        }
    }

    let duration_ms = if total_duration_secs > 0.0 {
        Some((total_duration_secs * 1000.0) as u64)
    } else {
        None
    };

    let summary = TestSummary {
        pass: pass_count,
        fail: fail_count,
        skip: skip_count,
        duration_ms,
    };

    Some(TestResult::new(summary, entries))
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::test_utils::load_fixture;

    // ========================================================================
    // Events as plain text
    // ========================================================================

    /// The events of a command with a package argument.
    fn read_events(output: &str) -> Option<EventRun> {
        super::read_events(output, false)
    }

    /// Events of package `p`, one for each `(action, test, output)`.
    fn events(list: &[(&str, &str, &str)]) -> String {
        list.iter()
            .map(|(action, test, output)| {
                let mut event = serde_json::json!({"Action": action, "Package": "p"});
                if !test.is_empty() {
                    event["Test"] = (*test).into();
                }
                if !output.is_empty() {
                    event["Output"] = (*output).into();
                }
                format!("{event}\n")
            })
            .collect()
    }

    #[test]
    fn events_of_a_failed_package_keep_the_text_of_plain_go() {
        let run = read_events(&events(&[
            ("output", "TestOk", "=== RUN   TestOk\n"),
            ("output", "TestOk", "printed by the test\n"),
            ("output", "TestOk", "    a_test.go:3: only with -v\n"),
            ("output", "TestOk", "--- PASS: TestOk (0.00s)\n"),
            ("pass", "TestOk", ""),
            ("output", "TestBad", "    a_test.go:7: no\n"),
            ("output", "TestBad", "--- FAIL: TestBad (0.00s)\n"),
            ("fail", "TestBad", ""),
            ("output", "", "FAIL\n"),
            ("output", "", "FAIL\tp\t0.2s\n"),
            ("fail", "", ""),
        ]))
        .unwrap();
        assert!(run.failed);
        assert_eq!(
            run.text,
            "printed by the test\n    a_test.go:7: no\n--- FAIL: TestBad (0.00s)\nFAIL\nFAIL\tp\t0.2s\n"
        );
        assert_eq!(run.unexplained, "printed by the test\n");
    }

    /// A test that never ends has no result of its own, so its text is the only
    /// trace of the cause.
    #[test]
    fn events_of_a_test_without_a_result_are_unexplained() {
        let run = read_events(&events(&[
            ("output", "TestBad", "--- FAIL: TestBad (0.00s)\n"),
            ("fail", "TestBad", ""),
            ("output", "TestSlow", "=== RUN   TestSlow\n"),
            ("output", "TestSlow", "panic: test timed out after 1s\n"),
            ("output", "", "FAIL\tp\t1.2s\n"),
            ("fail", "", ""),
        ]))
        .unwrap();
        assert_eq!(
            run.unexplained,
            "=== RUN   TestSlow\npanic: test timed out after 1s\n"
        );
    }

    /// The text of each result goes with that result, and a failure stays a failure.
    #[test]
    fn events_of_a_test_that_ran_again_keep_the_text_of_each_failure() {
        let result = |action: &'static str, log: &'static str, end: &'static str| {
            [
                ("output", "TestA", "=== RUN   TestA\n"),
                ("output", "TestA", log),
                ("output", "TestA", end),
                (action, "TestA", ""),
            ]
        };
        let failed = result("fail", "    a_test.go:7: no\n", "--- FAIL: TestA (0.00s)\n");
        let passed = result("pass", "    a_test.go:9: ok\n", "--- PASS: TestA (0.00s)\n");
        let end = [("output", "", "FAIL\tp\t0.2s\n"), ("fail", "", "")];
        for results in [[failed, passed], [passed, failed]] {
            let output = events(&[results.concat(), end.to_vec()].concat());
            let run = read_events(&output).unwrap();
            assert_eq!(
                run.text,
                "    a_test.go:7: no\n--- FAIL: TestA (0.00s)\nFAIL\tp\t0.2s\n"
            );
            let summary = try_parse_ndjson(&output).unwrap().summary;
            assert_eq!((summary.pass, summary.fail), (0, 1));
            assert!(!run.has_each_failure_in(&summary));
        }
    }

    /// The exit code 1 and the `FAIL` lines come with each failed test. Other lines
    /// of the package, and an event that skim does not know, can be a cause.
    #[test]
    fn events_of_a_package_are_explained_only_if_go_prints_them_for_a_failed_test() {
        let bad = [
            ("output", "TestBad", "--- FAIL: TestBad (0.00s)\n"),
            ("fail", "TestBad", ""),
        ];
        for (text, unexplained) in [
            ("exit status 1\n", ""),
            ("exit status 66\n", "exit status 66\n"),
            ("FAIL: no database\n", "FAIL: no database\n"),
            ("FAIL\tp [build failed]\n", "FAIL\tp [build failed]\n"),
        ] {
            let end = [("output", "", text), ("fail", "", "")];
            let run = read_events(&events(&[bad, end].concat())).unwrap();
            assert_eq!(run.unexplained, unexplained);
        }
        let run = read_events(&events(&[("new-event", "TestBad", "no database\n")])).unwrap();
        assert!(run.unexplained.contains("no database"));
    }

    /// Older versions of go print a compiler error as text between the events.
    #[test]
    fn events_keep_the_lines_that_are_no_event() {
        let run = read_events(&format!(
            "# p\n./a_test.go:6:1: undefined: x\n{}",
            events(&[("output", "", "FAIL\tp [build failed]\n"), ("fail", "", "")])
        ))
        .unwrap();
        assert!(run.failed);
        assert_eq!(run.text, run.unexplained);
        assert_eq!(
            run.text,
            "# p\n./a_test.go:6:1: undefined: x\nFAIL\tp [build failed]\n"
        );
        assert!(read_events("ok  \tp\t0.1s\n").is_none());
    }

    // ========================================================================
    // Tier 1: NDJSON tests
    // ========================================================================

    #[test]
    fn test_tier1_all_pass() {
        let input = load_fixture("test", "go_test_pass.json");
        let result = parse(&input);

        assert!(
            result.is_full(),
            "expected Full, got {}",
            result.tier_name()
        );

        if let ParseResult::Full(test_result) = &result {
            assert_eq!(test_result.summary.pass, 2, "expected 2 passing tests");
            assert_eq!(test_result.summary.fail, 0, "expected 0 failing tests");
            assert_eq!(test_result.summary.skip, 0, "expected 0 skipped tests");
            assert_eq!(test_result.entries.len(), 2, "expected 2 test entries");

            // Verify test names are prefixed with package
            assert!(
                test_result
                    .entries
                    .iter()
                    .all(|e| e.name.starts_with("example.com/pkg::")),
                "expected all test names to be prefixed with package, got: {:?}",
                test_result
                    .entries
                    .iter()
                    .map(|e| &e.name)
                    .collect::<Vec<_>>()
            );

            // Verify duration was extracted
            assert!(
                test_result.summary.duration_ms.is_some(),
                "expected duration to be present"
            );
        }
    }

    #[test]
    fn test_tier1_with_failures() {
        let input = load_fixture("test", "go_test_fail.json");
        let result = parse(&input);

        assert!(
            result.is_full(),
            "expected Full, got {}",
            result.tier_name()
        );

        if let ParseResult::Full(test_result) = &result {
            assert_eq!(test_result.summary.pass, 1, "expected 1 passing test");
            assert_eq!(test_result.summary.fail, 1, "expected 1 failing test");

            // Find the failing entry and verify detail is present
            let failed = test_result
                .entries
                .iter()
                .find(|e| e.outcome == TestOutcome::Fail)
                .expect("expected a failing test entry");

            assert!(
                failed.name.contains("TestDiv"),
                "expected failing test name to contain TestDiv, got: {}",
                failed.name
            );

            assert!(
                failed.detail.is_some(),
                "expected detail to be present for failed test"
            );

            let detail = failed.detail.as_ref().unwrap();
            assert!(
                detail.contains("expected 0, got 1"),
                "expected detail to contain error message, got: {detail}"
            );
        }
    }

    #[test]
    fn test_tier1_multi_package() {
        let input = r#"{"Time":"2024-01-01T00:00:00Z","Action":"run","Package":"pkg/a","Test":"TestA"}
{"Time":"2024-01-01T00:00:00Z","Action":"pass","Package":"pkg/a","Test":"TestA","Elapsed":0.001}
{"Time":"2024-01-01T00:00:00Z","Action":"pass","Package":"pkg/a","Elapsed":0.002}
{"Time":"2024-01-01T00:00:00Z","Action":"run","Package":"pkg/b","Test":"TestB"}
{"Time":"2024-01-01T00:00:00Z","Action":"pass","Package":"pkg/b","Test":"TestB","Elapsed":0.001}
{"Time":"2024-01-01T00:00:00Z","Action":"pass","Package":"pkg/b","Elapsed":0.003}
"#;

        let result = parse(input);
        assert!(
            result.is_full(),
            "expected Full, got {}",
            result.tier_name()
        );

        if let ParseResult::Full(test_result) = &result {
            assert_eq!(test_result.summary.pass, 2, "expected 2 passing tests");
            assert_eq!(test_result.entries.len(), 2, "expected 2 test entries");

            // Verify both packages are represented in test names
            let names: Vec<&str> = test_result
                .entries
                .iter()
                .map(|e| e.name.as_str())
                .collect();
            assert!(
                names.contains(&"pkg/a::TestA"),
                "expected pkg/a::TestA in entries, got: {names:?}"
            );
            assert!(
                names.contains(&"pkg/b::TestB"),
                "expected pkg/b::TestB in entries, got: {names:?}"
            );
        }
    }

    // ========================================================================
    // Tier 2: Regex fallback tests
    // ========================================================================

    #[test]
    fn test_tier2_regex_fallback() {
        let input = load_fixture("test", "go_test_text.txt");
        let result = parse(&input);

        assert!(
            result.is_degraded(),
            "expected Degraded, got {}",
            result.tier_name()
        );

        if let ParseResult::Degraded(test_result, markers) = &result {
            assert_eq!(test_result.summary.pass, 2, "expected 2 passing tests");
            assert_eq!(test_result.summary.fail, 0, "expected 0 failing tests");
            assert_eq!(test_result.entries.len(), 2, "expected 2 test entries");

            // Verify marker indicates regex fallback
            assert!(
                markers.contains(&"go test: JSON parse failed, using regex".to_string()),
                "expected 'go test: JSON parse failed, using regex' marker, got: {markers:?}"
            );

            // Verify duration was extracted from summary line
            assert!(
                test_result.summary.duration_ms.is_some(),
                "expected duration to be present from ok line"
            );

            // Verify test names are package-prefixed from ok summary line
            assert!(
                test_result
                    .entries
                    .iter()
                    .all(|e| e.name.starts_with("example.com/pkg::")),
                "expected all Tier 2 test names to be package-prefixed, got: {:?}",
                test_result
                    .entries
                    .iter()
                    .map(|e| &e.name)
                    .collect::<Vec<_>>()
            );
        }
    }

    // ========================================================================
    // Tier 3: Passthrough test
    // ========================================================================

    #[test]
    fn test_tier3_passthrough() {
        let input = "some random output\nwith no test patterns\nat all\n";
        let result = parse(input);

        assert!(
            result.is_passthrough(),
            "expected Passthrough, got {}",
            result.tier_name()
        );
    }

    // ========================================================================
    // Flag injection tests
    // ========================================================================

    #[test]
    fn test_flag_injection_skipped_with_v() {
        let args = vec!["-v".to_string(), "./...".to_string()];
        assert!(go_has_flag(&args, "-v"), "expected -v to be detected");
        assert!(
            !go_has_flag(&args, "-json"),
            "expected -json to NOT be detected"
        );
    }

    #[test]
    fn test_flag_injection_skipped_with_json() {
        let args = vec!["-json".to_string(), "./...".to_string()];
        assert!(go_has_flag(&args, "-json"), "expected -json to be detected");
        assert!(!go_has_flag(&args, "-v"), "expected -v to NOT be detected");
    }

    #[test]
    fn test_user_has_flag_with_equals() {
        let args = vec!["-json=true".to_string()];
        assert!(
            go_has_flag(&args, "-json"),
            "expected -json=true to match -json"
        );
    }

    #[test]
    fn test_user_has_flag_no_match() {
        let args = vec![
            "./...".to_string(),
            "-run".to_string(),
            "TestFoo".to_string(),
        ];
        assert!(
            !go_has_flag(&args, "-json"),
            "expected -json to NOT be detected"
        );
        assert!(!go_has_flag(&args, "-v"), "expected -v to NOT be detected");
    }

    // ========================================================================
    // Edge cases
    // ========================================================================

    #[test]
    fn test_empty_input() {
        let result = parse("");
        assert!(
            result.is_passthrough(),
            "expected Passthrough for empty input, got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_ndjson_with_only_package_events() {
        // Package-level pass/fail without any Test-level events should still
        // produce a Full result (found_any_event = true) but with no entries.
        let input = r#"{"Time":"2024-01-01T00:00:00Z","Action":"output","Package":"example.com/pkg","Output":"ok  \texample.com/pkg\t0.005s\n"}
{"Time":"2024-01-01T00:00:00Z","Action":"pass","Package":"example.com/pkg","Elapsed":0.005}
"#;

        let result = parse(input);
        assert!(
            result.is_full(),
            "expected Full for package-only events, got {}",
            result.tier_name()
        );

        if let ParseResult::Full(test_result) = &result {
            assert_eq!(
                test_result.entries.len(),
                0,
                "expected 0 test entries for package-only events"
            );
            assert_eq!(
                test_result.summary.pass, 0,
                "expected 0 pass (no test-level events)"
            );
        }
    }

    #[test]
    fn test_ndjson_skip_action() {
        let input = r#"{"Time":"2024-01-01T00:00:00Z","Action":"run","Package":"pkg","Test":"TestSkipped"}
{"Time":"2024-01-01T00:00:00Z","Action":"skip","Package":"pkg","Test":"TestSkipped","Elapsed":0.0}
"#;

        let result = parse(input);
        assert!(
            result.is_full(),
            "expected Full, got {}",
            result.tier_name()
        );

        if let ParseResult::Full(test_result) = &result {
            assert_eq!(test_result.summary.skip, 1, "expected 1 skipped test");
            assert_eq!(test_result.entries[0].outcome, TestOutcome::Skip);
        }
    }

    #[test]
    fn test_ndjson_malformed_lines_skipped() {
        let input = "not json\n{\"Action\":\"pass\",\"Package\":\"pkg\",\"Test\":\"TestA\"}\nalso not json\n";
        let result = parse(input);
        assert!(
            result.is_full(),
            "expected Full (valid NDJSON mixed with garbage), got {}",
            result.tier_name()
        );

        if let ParseResult::Full(test_result) = &result {
            assert_eq!(
                test_result.summary.pass, 1,
                "expected 1 passing test from valid line"
            );
        }
    }

    #[test]
    fn test_regex_with_skip_outcome() {
        let input = "=== RUN   TestSkipped\n--- SKIP: TestSkipped (0.00s)\nok      example.com/pkg 0.003s\n";
        let result = parse(input);
        // This should be Tier 2 (no NDJSON), Degraded
        // Actually, there's no valid JSON so Tier 1 fails, then Tier 2 regex finds it
        assert!(
            result.is_degraded(),
            "expected Degraded, got {}",
            result.tier_name()
        );

        if let ParseResult::Degraded(test_result, _) = &result {
            assert_eq!(test_result.summary.skip, 1, "expected 1 skipped test");
            // Verify package prefix from ok summary line
            assert_eq!(
                test_result.entries[0].name, "example.com/pkg::TestSkipped",
                "expected package-prefixed name"
            );
        }
    }

    // ========================================================================
    // `--` separator and flag edge cases
    // ========================================================================

    #[test]
    fn test_v_equals_false_still_injects_json() {
        // `-v=false` explicitly disables verbose mode, so -json should be injected.
        let args = vec!["-v=false".to_string(), "./...".to_string()];
        assert!(
            !go_has_flag(&args, "-v"),
            "expected -v=false to NOT be detected as -v"
        );
    }

    #[test]
    fn test_v_equals_true_skips_json_injection() {
        // `-v=true` enables verbose mode, so -json should NOT be injected.
        let args = vec!["-v=true".to_string(), "./...".to_string()];
        assert!(
            go_has_flag(&args, "-v"),
            "expected -v=true to be detected as -v"
        );
    }

    // ========================================================================
    // build_go_args tests
    // ========================================================================

    #[test]
    fn test_build_go_args_prepends_test_subcommand() {
        let args = vec!["./...".to_string()];
        let go_args = build_go_args(&args);
        assert_eq!(
            go_args[0], "test",
            "expected first arg to be 'test', got: {:?}",
            go_args
        );
    }

    #[test]
    fn test_build_go_args_injects_json_flag() {
        let args = vec!["./...".to_string()];
        let go_args = build_go_args(&args);
        assert!(
            go_args.contains(&"-json".to_string()),
            "expected -json to be injected, got: {go_args:?}"
        );
    }

    #[test]
    fn test_build_go_args_skips_json_injection_when_json_present() {
        let args = vec!["-json".to_string(), "./...".to_string()];
        let go_args = build_go_args(&args);
        let json_count = go_args.iter().filter(|a| a.as_str() == "-json").count();
        assert_eq!(
            json_count, 1,
            "expected exactly one -json flag, got {json_count}: {go_args:?}"
        );
    }

    #[test]
    fn test_build_go_args_skips_json_injection_when_v_present() {
        let args = vec!["-v".to_string(), "./...".to_string()];
        let go_args = build_go_args(&args);
        assert!(
            !go_args.contains(&"-json".to_string()),
            "expected -json NOT to be injected when -v present, got: {go_args:?}"
        );
    }

    #[test]
    fn arguments_after_a_separator_belong_to_the_test_binary() {
        for separator in ["-args", "--args", "--"] {
            for flag in ["-json", "-v", "-n=1"] {
                let args = ["./...", separator, flag, "-args"].map(String::from);
                assert_eq!(
                    build_go_args(&args),
                    ["test", "./...", "-json", separator, flag, "-args"]
                );
            }
            let args = ["-v", separator, "-n=1"].map(String::from);
            assert_eq!(build_go_args(&args), ["test", "-v", separator, "-n=1"]);
        }
    }

    /// Go prints the output of a test before its `--- FAIL` line.
    #[test]
    fn the_context_of_a_text_report_keeps_all_but_the_passed_tests() {
        let text = "=== RUN   TestA\n--- PASS: TestA (0.00s)\n=== RUN   TestB\n    \
                    b_test.go:5: expected 1\n--- FAIL: TestB (0.00s)\nFAIL\n\
                    ok  \tex.com/a\t0.1s\nFAIL\tex.com/b [build failed]\n";
        assert_eq!(
            without_passed_tests(text),
            "    b_test.go:5: expected 1\n--- FAIL: TestB (0.00s)\nFAIL\nFAIL\tex.com/b [build failed]"
        );
    }

    /// A test can print a line with the start of a go line.
    #[test]
    fn the_context_of_a_text_report_keeps_a_printed_line() {
        let printed = "=== RUN the server: connection refused ===\n--- PASS: 3 of 4 workers\n\
                       coverage: 40.0% of statements is below the limit\n\
                       coverage: 40.0% of statements in total is below the limit";
        assert_eq!(without_passed_tests(printed), printed);
    }

    /// A line with only the coverage belongs to the one package of the folder. Text of a test
    /// can not hide or move what the reader sees.
    #[test]
    fn a_coverage_has_the_name_of_its_package_and_no_control_character() {
        let own = Some("coverage: 25.0% of statements\n");
        for (text, of_folder, expected) in [
            ("ok  \tp\t0.1s\n", own, "p\tcoverage: 25.0% of statements"),
            ("ok  \tp\t0.1s\n", None, ""),
            ("ok  \tp\t0.1s\nok  \tq\t0.1s\n", own, ""),
            (
                "ok  \tp\t0.1s\tcoverage: 2.0% of statements in ./b, ./c\n",
                own,
                "p\tcoverage: 2.0% of statements in ./b, ./c",
            ),
            (
                "ok  \tp\u{202e}\t0.1s\tcoverage: 2.0% of statements in ./\u{202e}b\n",
                None,
                "p\\u{202e}\tcoverage: 2.0% of statements in ./\\u{202e}b",
            ),
            (
                "ok  \tp\t0.1s\tcoverage: 2.0% of statements in \u{1b}[2J\n",
                None,
                "",
            ),
            (
                "ok  \tp\t0.1s\tcoverage: 2.0% of statements is low\n",
                None,
                "",
            ),
        ] {
            assert_eq!(coverage_lines(text, of_folder), expected, "{text}");
        }
    }
}
