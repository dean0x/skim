//! Bounded text and JSON views of the same report rows.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use serde::Serialize;

use super::analysis::{AgentTotals, Analysis, Bar, Counts, ReadKind, Totals};
use super::args::{Detail, DiscoverArgs};
use super::measure::{CommandStatus, MeasureDecline};
use crate::cmd::report_view::{Count, DETAIL_ROWS, more_line};
use crate::cmd::{execution::write_line_to_stderr, ux::truncate_path_middle};
use crate::output::escape_text;

const FAMILY_ROWS: usize = 6;
const COMMAND_ROWS: usize = 8;
const PATH_CHARS: usize = 120;
const NO_SKIM_DATA: &str = "no skim data";

#[derive(Serialize)]
struct NamedRow<'a> {
    label: &'a str,
    #[serde(flatten)]
    totals: Totals,
}

#[derive(Serialize)]
struct CommandRow<'a> {
    label: &'a str,
    status: &'static str,
    #[serde(flatten)]
    totals: Totals,
}

#[derive(Serialize)]
struct FileRow {
    path: String,
    #[serde(flatten)]
    totals: Totals,
}

#[derive(Serialize)]
struct Window<'a> {
    since: &'a str,
    latest_only: bool,
}

#[derive(Serialize)]
struct Bash<'a> {
    #[serde(flatten)]
    totals: &'a Totals,
    outside_bar_tokens: u64,
}

#[derive(Serialize)]
struct Joined {
    sessions_queried: usize,
    rows: u64,
    net_tokens: i128,
    sessions_with_rows: usize,
}

#[derive(Serialize)]
struct BarView {
    numerator: u64,
    denominator: u64,
    threshold_percent: u64,
    met: Option<bool>,
}

impl From<Bar> for BarView {
    fn from(bar: Bar) -> Self {
        Self {
            numerator: bar.numerator,
            denominator: bar.denominator,
            threshold_percent: bar.percent,
            met: bar.met(),
        }
    }
}

#[derive(Serialize)]
struct Bars {
    a3: BarView,
    a4: BarView,
    a5: BarView,
    marker_views: usize,
    logged_views: usize,
}

#[derive(Serialize)]
struct Footer<'a> {
    #[serde(flatten)]
    counts: &'a Counts,
    read_declines: BTreeMap<&'static str, usize>,
    bash_declines: BTreeMap<&'static str, usize>,
}

#[derive(Serialize)]
struct SectionCounts {
    families: Count,
    commands: Count,
    non_rewritable_commands: Count,
    files: Count,
}

#[derive(Serialize)]
struct Report<'a> {
    version: u8,
    window: Window<'a>,
    agents: &'a BTreeMap<&'static str, AgentTotals>,
    read: &'a Totals,
    bash: Bash<'a>,
    families: Vec<NamedRow<'a>>,
    commands: Vec<CommandRow<'a>>,
    non_rewritable_commands: Vec<CommandRow<'a>>,
    files: Vec<FileRow>,
    join: Option<Joined>,
    #[serde(skip_serializing_if = "Option::is_none")]
    join_reason: Option<&'static str>,
    bars: Bars,
    counts: SectionCounts,
    footer: Footer<'a>,
}

fn capped<T>(mut rows: Vec<T>, limit: usize) -> (Vec<T>, Count) {
    let total = rows.len();
    rows.truncate(limit);
    let shown = rows.len();
    (rows, Count { total, shown })
}

fn token_order<T>(rows: &mut [T], key: impl Fn(&T) -> (u64, &str)) {
    rows.sort_unstable_by(|a, b| {
        let (a_tokens, a_name) = key(a);
        let (b_tokens, b_name) = key(b);
        b_tokens.cmp(&a_tokens).then_with(|| a_name.cmp(b_name))
    });
}

fn status_name(status: CommandStatus) -> &'static str {
    match status {
        CommandStatus::Rewritable => "rewritable",
        CommandStatus::RawByDesign => "raw by design",
        CommandStatus::Unhandled => "unhandled",
        CommandStatus::AlreadyCompact => "already compact",
        CommandStatus::ServedBySkim => "served by skim",
    }
}

fn add_totals(sum: &mut Totals, totals: &Totals) {
    sum.calls += totals.calls;
    sum.results += totals.results;
    sum.bytes += totals.bytes;
    sum.raw_tokens += totals.raw_tokens;
    sum.measured += totals.measured;
    sum.measured_raw_tokens += totals.measured_raw_tokens;
    sum.saved_tokens += totals.saved_tokens;
}

/// Each label gets one row. Use the status with most tokens, then most calls.
/// Status order breaks a tie. The row's totals cover all its included statuses.
fn command_rows(analysis: &Analysis, non_rewritable: bool) -> Vec<CommandRow<'_>> {
    let mut by_label = BTreeMap::new();
    for ((label, status), totals) in &analysis.commands {
        if non_rewritable && *status == CommandStatus::Rewritable {
            continue;
        }
        let key = (totals.raw_tokens, totals.calls);
        let (sum, chosen, max) = by_label
            .entry(label.as_str())
            .or_insert_with(|| (Totals::default(), *status, key));
        if key > *max {
            *max = key;
            *chosen = *status;
        }
        add_totals(sum, totals);
    }
    let mut rows: Vec<_> = by_label
        .into_iter()
        .map(|(label, (totals, status, _))| CommandRow {
            label,
            status: status_name(status),
            totals,
        })
        .collect();
    token_order(&mut rows, |row| (row.totals.raw_tokens, row.label));
    rows
}

fn read_kind_label(kind: ReadKind) -> &'static str {
    match kind {
        ReadKind::Code => "Read (code)",
        ReadKind::Markdown => "Read (Markdown)",
        ReadKind::Data => "Read (data)",
        ReadKind::Other => "Read (other)",
    }
}

fn family_rows(analysis: &Analysis, detail: bool) -> Vec<NamedRow<'_>> {
    let mut rows: Vec<_> = analysis
        .families
        .iter()
        .filter(|(label, _)| label.as_str() != "Read" && (detail || label.as_str() != "Bash"))
        .map(|(label, totals)| NamedRow {
            label,
            totals: *totals,
        })
        .collect();
    if detail {
        rows.extend(analysis.read_kinds.iter().map(|(kind, totals)| NamedRow {
            label: read_kind_label(*kind),
            totals: *totals,
        }));
    }
    token_order(&mut rows, |row| (row.totals.raw_tokens, row.label));
    rows
}

/// Escape after the cut. Text and JSON use this same printable path.
fn display_report_path(raw: &Path, home: Option<&Path>, no_truncate: bool) -> String {
    let shortened = home
        .and_then(|prefix| raw.strip_prefix(prefix).ok())
        .map(|tail| {
            if tail.as_os_str().is_empty() {
                "~".to_owned()
            } else {
                format!("~/{}", tail.to_string_lossy())
            }
        });
    let raw = raw.to_string_lossy();
    let path = shortened.as_deref().unwrap_or(&raw);
    if no_truncate {
        escape_text(path).into_owned()
    } else {
        escape_text(&truncate_path_middle(path, PATH_CHARS)).into_owned()
    }
}

pub(super) fn write_debug_paths(analysis: &Analysis, home: Option<&Path>) {
    // The walker uses canonical roots. Keep the home alias for providers that do not.
    let canonical_home = home.and_then(|path| path.canonicalize().ok());
    for (agent, path) in &analysis.session_paths {
        let prefix = home
            .filter(|home| path.starts_with(home))
            .or(canonical_home.as_deref());
        let path = display_report_path(path, prefix, false);
        let _ = write_line_to_stderr(&format!("{} session: {path}", agent.cli_name()));
    }
}

fn file_rows(
    analysis: &Analysis,
    args: &DiscoverArgs,
    home: Option<&Path>,
) -> (Vec<FileRow>, Count) {
    let mut by_path: BTreeMap<_, Totals> = BTreeMap::new();
    for (path, totals) in &analysis.read_files {
        let path = display_report_path(path, home, args.no_truncate);
        add_totals(by_path.entry(path).or_default(), totals);
    }
    let mut rows: Vec<_> = by_path
        .into_iter()
        .map(|(path, totals)| FileRow { path, totals })
        .collect();
    token_order(&mut rows, |row| (row.totals.raw_tokens, &row.path));
    capped(rows, DETAIL_ROWS)
}

const READ_REASONS: &[(MeasureDecline, &str)] = &[
    (MeasureDecline::PartialRead, "partial_read"),
    (MeasureDecline::ErrorResult, "error_result"),
    (MeasureDecline::EmptyRead, "empty_read"),
    (MeasureDecline::NoLanguage, "no_language"),
    (MeasureDecline::OverCap, "over_cap"),
    (MeasureDecline::TransformError, "transform_error"),
    (MeasureDecline::Panic, "panic"),
    (MeasureDecline::Degraded, "degraded"),
    (MeasureDecline::TokenizerNotReady, "tokenizer_not_ready"),
    (MeasureDecline::UnknownReadPrefix, "unknown_read_prefix"),
];

const BASH_REASONS: &[(MeasureDecline, &str)] = &[
    (MeasureDecline::ErrorResult, "error_result"),
    (MeasureDecline::OverCap, "over_cap"),
    (
        MeasureDecline::InterruptedOrPersisted,
        "interrupted_or_persisted",
    ),
    (MeasureDecline::Panic, "panic"),
    (MeasureDecline::TokenizerNotReady, "tokenizer_not_ready"),
    (MeasureDecline::Shape, "shape"),
    (MeasureDecline::NoParser, "no_parser"),
    (MeasureDecline::ParserDeclined, "parser_declined"),
];

fn declines(
    counts: &BTreeMap<MeasureDecline, usize>,
    reasons: &'static [(MeasureDecline, &'static str)],
) -> BTreeMap<&'static str, usize> {
    reasons
        .iter()
        .map(|(reason, label)| (*label, counts.get(reason).copied().unwrap_or_default()))
        .collect()
}

impl<'a> Report<'a> {
    fn new(analysis: &'a Analysis, args: &'a DiscoverArgs, home: Option<&Path>) -> Self {
        let family_detail = args.detail == Some(Detail::Families);
        let command_limit = if args.detail == Some(Detail::Commands) {
            DETAIL_ROWS
        } else {
            COMMAND_ROWS
        };
        let family_limit = if family_detail {
            DETAIL_ROWS
        } else {
            FAMILY_ROWS
        };
        let (families, family_count) = capped(family_rows(analysis, family_detail), family_limit);
        let (commands, command_count) = capped(command_rows(analysis, false), command_limit);
        let (non_rewritable_commands, non_rewritable_count) =
            capped(command_rows(analysis, true), command_limit);
        let (files, file_count) = if args.detail == Some(Detail::Files) {
            file_rows(analysis, args, home)
        } else {
            (Vec::new(), Count { total: 0, shown: 0 })
        };
        let [a3, a4, a5] = analysis.bars().map(BarView::from);
        let join = analysis.join.data.as_ref().map(|data| Joined {
            sessions_queried: analysis.join.sessions_queried,
            rows: data.rows,
            net_tokens: data.net_tokens,
            sessions_with_rows: data.sessions_with_rows,
        });
        Self {
            version: 2,
            window: Window {
                since: args.since_label.as_deref().unwrap_or("24h"),
                latest_only: args.filter.latest_only,
            },
            agents: &analysis.agents,
            read: &analysis.read,
            bash: Bash {
                totals: &analysis.bash,
                outside_bar_tokens: analysis.outside_bar_tokens,
            },
            families,
            commands,
            non_rewritable_commands,
            files,
            join_reason: join.is_none().then_some(NO_SKIM_DATA),
            join,
            bars: Bars {
                a3,
                a4,
                a5,
                marker_views: analysis.marker_views,
                logged_views: analysis.logged_views,
            },
            counts: SectionCounts {
                families: family_count,
                commands: command_count,
                non_rewritable_commands: non_rewritable_count,
                files: file_count,
            },
            footer: Footer {
                counts: &analysis.counts,
                read_declines: declines(&analysis.read_declines, READ_REASONS),
                bash_declines: declines(&analysis.bash_declines, BASH_REASONS),
            },
        }
    }

    fn write_text(&self, w: &mut impl Write, detail: Option<Detail>) -> std::io::Result<()> {
        let counts = self.footer.counts;
        let calls: usize = self.agents.values().map(|agent| agent.calls).sum();
        let results: usize = self.agents.values().map(|agent| agent.results).sum();
        let agents = self.agents.keys().copied().collect::<Vec<_>>().join(", ");
        let latest = if self.window.latest_only {
            ", latest only"
        } else {
            ""
        };
        writeln!(
            w,
            "{} sessions; {calls} calls; {results} results; window: {}{latest}; agents: {agents}",
            counts.files_read, self.window.since
        )?;
        write_measured(w, "Read", self.read, None)?;
        write_measured(
            w,
            "Bash",
            self.bash.totals,
            Some(self.bash.outside_bar_tokens),
        )?;
        self.write_families(w, detail == Some(Detail::Families))?;
        writeln!(w, "Commands:")?;
        for row in &self.commands {
            writeln!(
                w,
                "  {} [{}]: {} calls; {} tokens",
                row.label, row.status, row.totals.calls, row.totals.raw_tokens
            )?;
        }
        write_more(w, self.counts.commands, "commands")?;
        if detail == Some(Detail::Files) {
            writeln!(w, "Read files:")?;
            for row in &self.files {
                writeln!(
                    w,
                    "  {}: {} results; {} tokens; {} saved",
                    row.path, row.totals.results, row.totals.raw_tokens, row.totals.saved_tokens
                )?;
            }
            write_more(w, self.counts.files, "files")?;
        }
        if let Some(join) = &self.join {
            writeln!(
                w,
                "Skim: {} rows; {} net tokens; rows in {} of {} sessions",
                join.rows, join.net_tokens, join.sessions_with_rows, join.sessions_queried
            )?;
        } else {
            writeln!(w, "Skim: {NO_SKIM_DATA}")?;
        }
        write_bar(w, "A3 grep/rg", &self.bars.a3, format_args!(""))?;
        write_bar(
            w,
            "A4 re-runs",
            &self.bars.a4,
            format_args!(
                "; {} marker views; {} logged views",
                self.bars.marker_views, self.bars.logged_views
            ),
        )?;
        write_bar(w, "A5 git diff", &self.bars.a5, format_args!(""))?;
        write_scan_footer(w, counts, false).map(|_| ())
    }

    fn write_families(&self, w: &mut impl Write, detail: bool) -> std::io::Result<()> {
        if detail {
            writeln!(w, "Families:")?;
            for row in &self.families {
                writeln!(
                    w,
                    "  {}: {} calls; {} results; {} bytes; {} tokens; {} saved",
                    row.label,
                    row.totals.calls,
                    row.totals.results,
                    row.totals.bytes,
                    row.totals.raw_tokens,
                    row.totals.saved_tokens
                )?;
            }
        } else {
            write!(w, "Other families:")?;
            if self.families.is_empty() {
                write!(w, " none")?;
            }
            for (index, row) in self.families.iter().enumerate() {
                if index != 0 {
                    write!(w, ";")?;
                }
                write!(w, " {} ({} bytes", row.label, row.totals.bytes)?;
                if row.label == "Grep" {
                    write!(w, ", {} tokens", row.totals.raw_tokens)?;
                }
                write!(w, ")")?;
            }
            writeln!(w)?;
        }
        write_more(w, self.counts.families, "families")
    }
}

/// An empty, incomplete scan has one count line. Full reports keep all three.
fn write_scan_footer(w: &mut impl Write, counts: &Counts, brief: bool) -> std::io::Result<bool> {
    let diagnostics = [
        ("bad lines", counts.bad_lines),
        ("unmatched results", counts.unmatched_results),
        ("unknown Read prefixes", counts.unknown_read_prefixes),
        ("results not measured", counts.results_not_measured),
    ];
    let bounds = [
        ("nested files not read", counts.nested_not_read),
        ("walks capped", counts.walks_capped),
        ("pairs left out", counts.pairs_left_out),
        ("labels over cap", counts.labels_over_cap),
        ("commands over cap", counts.commands_over_cap),
    ];
    let sections = [diagnostics.as_slice(), bounds.as_slice()];
    if brief
        && counts.files_skipped == 0
        && counts.files_left_out == 0
        && sections
            .iter()
            .flat_map(|section| section.iter())
            .all(|&(_, n)| n == 0)
    {
        return Ok(false);
    }
    write!(
        w,
        "files read: {}; files skipped: {}; files left out: {}",
        counts.files_read, counts.files_skipped, counts.files_left_out
    )?;
    for section in sections {
        let mut separator = if brief { "; " } else { "\n" };
        for &(label, count) in section {
            if !brief || count != 0 {
                write!(w, "{separator}{label}: {count}")?;
                separator = "; ";
            }
        }
    }
    writeln!(w)?;
    Ok(true)
}

fn write_measured(
    w: &mut impl Write,
    label: &str,
    totals: &Totals,
    outside: Option<u64>,
) -> std::io::Result<()> {
    writeln!(
        w,
        "{label}: {} calls; {} results; {} bytes; {} tokens",
        totals.calls, totals.results, totals.bytes, totals.raw_tokens
    )?;
    write!(
        w,
        "  {} measured; {} tokens in measured input; {} tokens saved",
        totals.measured, totals.measured_raw_tokens, totals.saved_tokens
    )?;
    if let Some(outside) = outside {
        write!(w, "; {outside} tokens outside the bars")?;
    }
    writeln!(w)
}

fn write_more(w: &mut impl Write, count: Count, section: &str) -> std::io::Result<()> {
    if let Some(notice) = more_line(count.hidden(), format_args!("--detail {section}")) {
        writeln!(w, "{notice}")?;
    }
    Ok(())
}

fn write_bar(
    w: &mut impl Write,
    label: &str,
    bar: &BarView,
    extra: std::fmt::Arguments<'_>,
) -> std::io::Result<()> {
    write!(w, "{label}: {}/{}", bar.numerator, bar.denominator)?;
    match bar.met {
        None => write!(w, " (no data)")?,
        Some(met) => write!(
            w,
            " ({}; bar {}%)",
            if met { "met" } else { "not met" },
            bar.threshold_percent
        )?,
    }
    writeln!(w, "{extra}")
}

pub(super) fn render(
    analysis: &Analysis,
    args: &DiscoverArgs,
    home: Option<&Path>,
) -> anyhow::Result<Vec<u8>> {
    let mut output = Vec::new();
    if args.json_output {
        let report = Report::new(analysis, args, home);
        writeln!(output, "{}", serde_json::to_string(&report)?)?;
    } else if analysis.sources_found == 0 {
        writeln!(output, "No AI agent sessions found.")?;
    } else if analysis.counts.files_read == 0 || analysis.families.is_empty() {
        if !write_scan_footer(&mut output, &analysis.counts, true)? {
            let message = if analysis.counts.files_read == 0 {
                "No sessions in the specified time window."
            } else {
                "No tool invocations found in the specified time window."
            };
            writeln!(output, "{message}")?;
        }
    } else {
        Report::new(analysis, args, home).write_text(&mut output, args.detail)?;
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};
    use std::path::PathBuf;

    fn sample() -> Analysis {
        let mut analysis = Analysis {
            sources_found: 1,
            ..Analysis::default()
        };
        analysis.counts.files_read = 1;
        for n in 0..40 {
            analysis.commands.insert(
                (format!("tool-{n:02}"), CommandStatus::Unhandled),
                Totals {
                    calls: 1,
                    results: 1,
                    raw_tokens: n + 1,
                    ..Totals::default()
                },
            );
        }
        for n in 0..9 {
            analysis.families.insert(
                format!("Family{n}"),
                Totals {
                    calls: 1,
                    results: 1,
                    raw_tokens: n + 1,
                    ..Totals::default()
                },
            );
        }
        analysis
    }

    fn rendered(analysis: &Analysis, args: &DiscoverArgs) -> String {
        String::from_utf8(render(analysis, args, Some(Path::new("/demo"))).unwrap()).unwrap()
    }

    #[test]
    fn empty_scan_with_all_files_skipped_prints_counts_only() {
        let mut analysis = Analysis {
            sources_found: 1,
            ..Analysis::default()
        };
        analysis.counts.files_skipped = 2;
        assert_eq!(
            rendered(&analysis, &DiscoverArgs::default()),
            "files read: 0; files skipped: 2; files left out: 0\n"
        );
    }

    #[test]
    fn empty_scan_with_bounds_prints_counts_only() {
        let mut analysis = Analysis {
            sources_found: 1,
            ..Analysis::default()
        };
        analysis.counts.files_left_out = 3;
        analysis.counts.walks_capped = 1;
        assert_eq!(
            rendered(&analysis, &DiscoverArgs::default()),
            "files read: 0; files skipped: 0; files left out: 3; walks capped: 1\n"
        );
    }

    #[test]
    fn empty_scan_without_omissions_keeps_the_fixed_lines() {
        let mut analysis = Analysis::default();
        let args = DiscoverArgs::default();
        assert_eq!(rendered(&analysis, &args), "No AI agent sessions found.\n");
        analysis.sources_found = 1;
        assert_eq!(
            rendered(&analysis, &args),
            "No sessions in the specified time window.\n"
        );
        analysis.counts.files_read = 1;
        assert_eq!(
            rendered(&analysis, &args),
            "No tool invocations found in the specified time window.\n"
        );
    }

    #[test]
    fn default_text_is_at_most_30_lines_with_exact_more_lines() {
        let text = rendered(&sample(), &DiscoverArgs::default());
        assert!(text.lines().count() <= 30);
        for notice in ["3 more (--detail families)", "32 more (--detail commands)"] {
            assert_eq!(text.lines().filter(|line| *line == notice).count(), 1);
        }
        assert!(text.find("tool-39").unwrap() < text.find("tool-38").unwrap());
        assert!(!text.contains("tool-31"));
    }

    #[test]
    fn json_is_one_line_with_version_2_and_counts() {
        let text = rendered(
            &sample(),
            &DiscoverArgs {
                json_output: true,
                ..DiscoverArgs::default()
            },
        );
        assert_eq!(text.lines().count(), 1);
        let data: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(data["version"], 2);
        assert_eq!(data["counts"]["families"], json!({"total":9,"shown":6}));
        assert_eq!(data["counts"]["commands"], json!({"total":40,"shown":8}));
        assert_eq!(data["non_rewritable_commands"][0]["label"], "tool-39");
    }

    #[test]
    fn decline_counts_have_the_correct_json_keys_and_text_totals() {
        use MeasureDecline::*;

        let mut analysis = sample();
        analysis.read_declines = BTreeMap::from([
            (PartialRead, 1),
            (ErrorResult, 2),
            (EmptyRead, 3),
            (NoLanguage, 4),
            (OverCap, 5),
            (TransformError, 6),
            (Panic, 7),
            (Degraded, 8),
            (TokenizerNotReady, 9),
            (UnknownReadPrefix, 10),
        ]);
        analysis.bash_declines = BTreeMap::from([
            (ErrorResult, 2),
            (OverCap, 5),
            (Panic, 7),
            (TokenizerNotReady, 9),
            (InterruptedOrPersisted, 11),
            (Shape, 12),
            (NoParser, 13),
            (ParserDeclined, 14),
        ]);
        analysis.counts.unknown_read_prefixes = 10;
        analysis.counts.results_not_measured = 128;
        let data: Value = serde_json::from_str(&rendered(
            &analysis,
            &DiscoverArgs {
                json_output: true,
                ..DiscoverArgs::default()
            },
        ))
        .unwrap();
        assert_eq!(
            data["footer"]["read_declines"],
            json!({"partial_read":1, "error_result":2, "empty_read":3, "no_language":4,
                   "over_cap":5, "transform_error":6, "panic":7, "degraded":8,
                   "tokenizer_not_ready":9, "unknown_read_prefix":10})
        );
        assert_eq!(
            data["footer"]["bash_declines"],
            json!({"error_result":2, "over_cap":5, "panic":7, "tokenizer_not_ready":9,
                   "interrupted_or_persisted":11, "shape":12, "no_parser":13,
                   "parser_declined":14})
        );
        let text = rendered(&analysis, &DiscoverArgs::default());
        assert!(text.lines().any(|line| line == "bad lines: 0; unmatched results: 0; unknown Read prefixes: 10; results not measured: 128"));
    }

    #[test]
    fn text_footer_has_at_most_three_lines() {
        let mut analysis = sample();
        analysis.counts.files_skipped = 2;
        analysis.counts.bad_lines = 3;
        analysis.counts.results_not_measured = 4;
        let text = rendered(&analysis, &DiscoverArgs::default());
        let (_, footer) = text.split_once("files read:").unwrap();
        assert!(footer.lines().count() <= 3);
        for field in [
            "files skipped: 2",
            "bad lines: 3",
            "results not measured: 4",
        ] {
            assert!(footer.contains(field));
        }
    }

    #[test]
    fn bars_print_numerator_denominator_and_no_data() {
        let mut analysis = sample();
        analysis.bash_bar_tokens = 20;
        analysis.grep_bash_tokens = 2;
        let text = rendered(&analysis, &DiscoverArgs::default());
        assert!(text.contains("A3 grep/rg: 2/20 (met; bar 10%)"));
        assert!(text.contains("A4 re-runs: 0/0 (no data)"));
        assert!(text.contains("A5 git diff: 0/20 (not met; bar 10%)"));
    }

    #[test]
    fn rerun_bar_prints_five_percent() {
        let mut analysis = sample();
        analysis.views = 20;
        analysis.reruns = 1;
        let text = rendered(&analysis, &DiscoverArgs::default());
        assert!(
            text.lines()
                .any(|line| line.starts_with("A4 re-runs:") && line.contains("bar 5%"))
        );
    }

    #[test]
    fn families_split_read_into_code_markdown_and_data() {
        let mut analysis = sample();
        for (kind, calls) in [
            (ReadKind::Code, 2),
            (ReadKind::Markdown, 3),
            (ReadKind::Data, 4),
        ] {
            analysis.read_kinds.insert(
                kind,
                Totals {
                    calls,
                    ..Totals::default()
                },
            );
        }
        let args = DiscoverArgs {
            detail: Some(Detail::Families),
            ..DiscoverArgs::default()
        };
        let text = rendered(&analysis, &args);
        assert!(text.contains("Read (code): 2 calls"));
        assert!(text.contains("Read (Markdown): 3 calls"));
        assert!(text.contains("Read (data): 4 calls"));
    }

    #[test]
    fn printed_path_is_escaped_cut_and_tilde_in_text_and_json() {
        let mut analysis = sample();
        analysis.read_files.insert(
            PathBuf::from(format!("/demo/{}/note\nname.rs", "a".repeat(200))),
            Totals {
                calls: 1,
                results: 1,
                ..Totals::default()
            },
        );
        let args = DiscoverArgs {
            detail: Some(Detail::Files),
            ..DiscoverArgs::default()
        };
        let text = rendered(&analysis, &args);
        let data: Value = serde_json::from_str(&rendered(
            &analysis,
            &DiscoverArgs {
                json_output: true,
                ..args
            },
        ))
        .unwrap();
        let path = data["files"][0]["path"].as_str().unwrap();
        assert!(
            path.starts_with("~/") && path.ends_with("…/note\\x0Aname.rs"),
            "{path}"
        );
        assert_eq!(path.replace("\\x0A", "\n").chars().count(), 120);
        assert!(text.contains(path));
    }
}
