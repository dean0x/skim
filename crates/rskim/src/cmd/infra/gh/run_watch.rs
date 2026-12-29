//! `gh run watch`: the last screen, and one line for each change of a job.
//!
//! Into a pipe, `gh` prints one whole screen at each refresh: a banner, the run, each
//! job with its steps, and the annotations. A later screen replaces an earlier one, so
//! the last screen is the answer and comes out as `gh` printed it.
//!
//! # What a replaced screen leaves behind
//!
//! A line of a replaced screen goes only if it has a known form: the banner, the two
//! lines of the run, a section title, a job or a step. The first line of a job, and each
//! change of its symbol, come out when the screen is replaced. Each other line, such as
//! an annotation, is kept and comes out at the end if the last screen does not have it:
//! `gh` can leave an annotation out of a later screen.
//!
//! A count of the replaced screens stands before the last screen.
//!
//! # DESIGN NOTE (AD-GRW-1) — ANSI strip in reader, not parser
//!
//! The streaming harness splits on `\n`, strips a trailing `\r` and removes ANSI
//! escape codes before a line reaches this parser (see `streaming.rs`).

use std::collections::HashMap;
use std::process::ExitCode;
use std::sync::LazyLock;

use regex::Regex;

use super::streaming::{
    StreamConfig, StreamTotals, StreamingParser, run_streamed_spawned, run_streamed_stdin,
};

// ============================================================================
// Bounds and known forms
// ============================================================================

/// Most lines of one screen that skim holds. A longer screen goes out as it arrives.
const MAX_SCREEN_LINES: usize = 4096;

/// Most jobs whose changes skim follows. The last screen shows each job in any case.
const MAX_STREAM_JOBS: usize = 256;

/// Most blocks of other lines that skim holds. A further one goes out as it arrives.
const MAX_KEPT_BLOCKS: usize = 256;

const BANNER_START: &str = "Refreshing run status every ";
const BANNER_END: &str = " seconds. Press Ctrl+C to quit.";

/// The first line of a screen: symbol, branch, workflow and run number.
static RE_HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^[✓X*\-] .+ · \d+(?: \(Attempt #\d+\))?$").expect("valid header pattern")
});

/// The second line of a screen.
static RE_TRIGGERED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^Triggered via \S+ .*ago$").expect("valid trigger pattern"));

/// A job: its symbol, its name, its time and its id.
static RE_JOB: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^([✓X*\-]) .+ \(ID (\d+)\)$").expect("valid job pattern"));

/// A step of a job.
static RE_STEP: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^  [✓X*\-] \S").expect("valid step pattern"));

// ============================================================================
// Public entry point
// ============================================================================

/// Run `gh run watch` with streaming compression.
///
/// Supports two modes:
/// - **Pipe mode** (`gh run watch | skim gh run watch`): when stdin is
///   piped and no args are provided, reads from stdin via
///   [`run_streamed_stdin`].
/// - **Spawn mode** (`skim gh run watch <id>`): spawns `gh run watch
///   [args]` as a child process via [`run_streamed_spawned`].
///
/// A command with `--exit-status` does not come here: `gh::run` starts it as typed.
pub(super) fn run_watch(args: &[String], ctx: &crate::cmd::RunContext) -> anyhow::Result<ExitCode> {
    // architecture-14: `gh run watch` streams real-time status updates over an
    // extended period.  There is no well-defined JSON envelope for a streaming
    // response, so `--json` cannot be honoured.  Fail loudly per the MUST
    // "fail loud, never silently" design constraint rather than silently
    // returning plain text.
    if ctx.json_output {
        eprintln!(
            "skim: `gh run watch --json` is not supported — \
             `gh run watch` streams live status updates and has no JSON output shape.\n\
             Omit --json to get compressed streaming text output."
        );
        return Ok(ExitCode::FAILURE);
    }

    let parser = Box::new(RunWatchParser::new());

    let label = super::super::build_streaming_label(
        "infra",
        "gh",
        "run watch",
        args,
        ctx.show_stats,
        ctx.analytics_enabled,
    );

    let cfg = StreamConfig {
        analytics_enabled: ctx.analytics_enabled,
        label,
        session_id: ctx.session_id.clone(),
    };

    // Pipe mode: stdin is piped and no run-ID args were given (AD-STR-2).
    if crate::cmd::should_read_stdin(args) {
        return Ok(run_streamed_stdin(parser, cfg));
    }

    // Spawn mode: build `gh run watch [args]` and stream its output.
    let mut gh_args = vec!["run".to_string(), "watch".to_string()];
    gh_args.extend_from_slice(args);

    Ok(run_streamed_spawned(parser, "gh", &gh_args, cfg))
}

// ============================================================================
// Screens
// ============================================================================

/// Where the banner of `gh` starts in `line`. A text with no line end can stand
/// before it.
fn banner_start(line: &str) -> Option<usize> {
    let rest = line.strip_suffix(BANNER_END)?;
    let at = rest.rfind(BANNER_START)?;
    let seconds = &rest[at + BANNER_START.len()..];
    (!seconds.is_empty() && seconds.bytes().all(|b| b.is_ascii_digit())).then_some(at)
}

/// A job line of a screen.
struct Job<'a> {
    id: &'a str,
    symbol: &'a str,
    line: &'a str,
}

/// The lines of a screen that can tell something.
struct Facts<'a> {
    jobs: Vec<Job<'a>>,
    /// Blocks of lines that have no known form, such as annotations.
    other: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Run,
    Jobs,
    Annotations,
}

/// Sort the lines of one screen. A line that is neither in [`Facts`] nor of a known
/// form does not exist: each unknown line goes into a block.
fn read_screen(screen: &[String]) -> Facts<'_> {
    let mut jobs = Vec::new();
    let mut other = Vec::new();
    let mut block: Vec<&str> = Vec::new();
    let mut section = Section::Run;
    let mut end_block = |block: &mut Vec<&str>| {
        if !block.is_empty() {
            other.push(block.join("\n"));
            block.clear();
        }
    };

    for line in screen.iter().map(String::as_str) {
        if line.is_empty() || banner_start(line) == Some(0) {
            end_block(&mut block);
        } else if line == "JOBS" && section == Section::Run {
            end_block(&mut block);
            section = Section::Jobs;
        } else if line == "ANNOTATIONS" && section != Section::Annotations {
            end_block(&mut block);
            section = Section::Annotations;
        } else if section == Section::Run
            && (RE_HEADER.is_match(line) || RE_TRIGGERED.is_match(line))
        {
            // The last screen has the run.
        } else if section == Section::Jobs
            && let Some(caps) = RE_JOB.captures(line)
            && let (Some(symbol), Some(id)) = (caps.get(1), caps.get(2))
        {
            jobs.push(Job {
                id: id.as_str(),
                symbol: symbol.as_str(),
                line,
            });
        } else if section == Section::Jobs && RE_STEP.is_match(line) {
            // The last screen has the steps.
        } else {
            block.push(line);
        }
    }
    end_block(&mut block);

    Facts { jobs, other }
}

// ============================================================================
// Parser implementation
// ============================================================================

/// Streaming parser for `gh run watch` output. It holds the screen that arrives.
#[derive(Default)]
pub(super) struct RunWatchParser {
    screen: Vec<String>,
    /// Whether [`Self::screen`] has the two lines of a run.
    has_header: bool,
    /// Screens of a run that a later screen replaced.
    replaced: usize,
    /// The symbol of each job, by its id.
    jobs: HashMap<String, String>,
    /// Blocks of replaced screens that have no known form.
    kept: Vec<String>,
    totals: StreamTotals,
}

impl RunWatchParser {
    pub(super) fn new() -> Self {
        Self::default()
    }

    /// Drop the screen that a new one replaces. What it tells that the reader does not
    /// have yet goes to `out`, or to [`Self::kept`] until the end.
    fn replace_screen(&mut self, out: &mut Vec<String>) {
        let screen = std::mem::take(&mut self.screen);
        if std::mem::take(&mut self.has_header) {
            self.replaced += 1;
        }
        let facts = read_screen(&screen);
        for job in facts.jobs {
            let known = self.jobs.get(job.id);
            if known.is_some_and(|symbol| symbol == job.symbol)
                || (known.is_none() && self.jobs.len() >= MAX_STREAM_JOBS)
            {
                continue;
            }
            self.jobs.insert(job.id.to_string(), job.symbol.to_string());
            out.push(job.line.to_string());
        }
        for block in facts.other {
            if self.kept.contains(&block) {
                continue;
            }
            if self.kept.len() < MAX_KEPT_BLOCKS {
                self.kept.push(block);
            } else {
                out.push(block);
            }
        }
    }

    fn emit(&mut self, lines: Vec<String>) -> Option<String> {
        if lines.is_empty() {
            return None;
        }
        let text = lines.join("\n");
        self.totals.compressed_bytes += text.len() + 1;
        Some(text)
    }
}

impl StreamingParser for RunWatchParser {
    /// Hold the line. A new screen starts at a banner, or at the two lines of a run.
    fn on_line(&mut self, line: &str) -> Option<String> {
        self.totals.raw_bytes += line.len() + 1;
        let mut out = Vec::new();

        if let Some(at) = banner_start(line) {
            let (before, banner) = line.split_at(at);
            if !before.is_empty() {
                self.screen.push(before.to_string());
            }
            self.replace_screen(&mut out);
            self.screen.push(banner.to_string());
        } else {
            if RE_TRIGGERED.is_match(line)
                && self.screen.last().is_some_and(|l| RE_HEADER.is_match(l))
            {
                if self.has_header {
                    let header = self.screen.pop();
                    self.replace_screen(&mut out);
                    self.screen.extend(header);
                }
                self.has_header = true;
            }
            self.screen.push(line.to_string());
        }

        if self.screen.len() >= MAX_SCREEN_LINES {
            out.append(&mut self.screen);
        }
        self.emit(out)
    }

    /// The kept blocks that the last screen does not have, the count of the replaced
    /// screens, and the last screen.
    fn finalize(mut self: Box<Self>) -> Option<String> {
        let last = std::mem::take(&mut self.screen);
        let shown = read_screen(&last).other;
        let mut out = std::mem::take(&mut self.kept);
        out.retain(|block| !shown.contains(block));
        // The notice stands before the screen that it describes.
        out.extend(crate::output::elision_marker(
            1,
            self.replaced + 1,
            "refreshes",
        ));
        out.extend(last);
        self.emit(out)
    }

    fn totals(&self) -> StreamTotals {
        self.totals
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    const BANNER: &str = "Refreshing run status every 3 seconds. Press Ctrl+C to quit.";

    /// Give the parser each line and then the end. Gives all that it prints.
    fn view(lines: &[&str]) -> String {
        let mut parser = Box::new(RunWatchParser::new());
        let mut out: Vec<String> = lines.iter().filter_map(|l| parser.on_line(l)).collect();
        out.extend(parser.finalize());
        out.join("\n")
    }

    fn screen(job: &'static str) -> Vec<&'static str> {
        vec![
            "* main CI · 451",
            "Triggered via push about 1 minute ago",
            "",
            "JOBS",
            job,
            "  * Run make",
            "",
        ]
    }

    #[test]
    fn test_one_screen_comes_out_as_it_is() {
        let lines = screen("* build (ID 9)");
        assert_eq!(view(&lines), lines.join("\n"));
    }

    #[test]
    fn test_a_change_of_a_job_shows_one_time() {
        let mut lines = Vec::new();
        for job in [
            "* build (ID 9)",
            "* build (ID 9)",
            "X build in 4s (ID 9)",
            "X build in 4s (ID 9)",
        ] {
            lines.push(BANNER);
            lines.extend(screen(job));
        }
        let last = screen("X build in 4s (ID 9)");
        lines.extend(&last);
        assert_eq!(
            view(&lines),
            format!(
                "* build (ID 9)\nX build in 4s (ID 9)\n[skim] 4 refreshes omitted \
                 (1 of 5 shown) — SKIM_PASSTHROUGH=1 for full output\n{}",
                last.join("\n")
            )
        );
    }

    #[test]
    fn test_two_jobs_with_one_name_are_two_jobs() {
        let mut lines = screen("* build (ID 9)");
        lines.insert(5, "* build (ID 10)");
        lines.extend(screen("* build (ID 9)"));
        let out = view(&lines);
        assert!(
            out.starts_with("* build (ID 9)\n* build (ID 10)\n"),
            "{out}"
        );
    }

    /// The words of the banner inside another line start no screen.
    #[test]
    fn test_banner_needs_a_number_and_its_end() {
        assert_eq!(banner_start(BANNER), Some(0));
        assert_eq!(banner_start(&format!("a note{BANNER}")), Some(6));
        assert_eq!(
            banner_start("Refreshing run status every few seconds. Press Ctrl+C to quit."),
            None
        );
        assert_eq!(banner_start(&format!("{BANNER} (test)")), None);
    }

    #[test]
    fn test_a_screen_above_the_limit_goes_out_as_it_arrives() {
        let mut parser = Box::new(RunWatchParser::new());
        let early: Vec<String> = (0..MAX_SCREEN_LINES)
            .filter_map(|n| parser.on_line(&format!("line {n}")))
            .collect();
        assert_eq!(early.len(), 1);
        assert!(early[0].starts_with("line 0\n"));
        assert_eq!(early[0].lines().count(), MAX_SCREEN_LINES);
        assert!(parser.finalize().is_none());
    }
}
