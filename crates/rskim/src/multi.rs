//! Multi-file processing: glob patterns, directory traversal, and parallel execution.
//!
//! Orchestrates [`crate::process::process_file`] over multiple inputs using rayon
//! for parallelism. Uses the `ignore` crate (from ripgrep) for directory walking,
//! which respects `.gitignore`, `.ignore`, and `.git/info/exclude` by default.

use globset::GlobBuilder;
use ignore::{DirEntry, WalkBuilder};
use rayon::prelude::*;
use std::borrow::Cow;
use std::collections::HashSet;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use rskim_core::{
    ElidedSide, KeptDeclarations, Language, Mode, TruncationCountSource, detect_language_from_path,
    elision_marker_line, truncate_with_count_source,
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use crate::cascade::{RungWalk, prefers_types, serde_rungs, walk_rungs};
use crate::cmd::{FileCopyError, copy_file_raw, display_path};
use crate::output::{
    ELISION_HINT, EmittedNotice, MAX_STDOUT_CHARS, RunBudget, RunNoticeFacts, emitted_notice_cost,
    emitted_views_notice, escape_text, run_trailer_line, run_view_marker, within_output_limit,
};
use crate::process::{
    ProcessOptions, ProcessResult, process_file, raw_line_cut_of, report_token_stats,
    run_budget_applies,
};
use crate::run_budget::{
    Body, Piece, PlannedBody, RUN_SUM_STOP_FACTOR, ViewHead, ViewTail, body_boundary,
    core_cut_share, cut_content, piece_separator, plan_char_cut, plan_cut, view_lines,
};

/// Options for multi-file processing
#[derive(Debug, Clone)]
pub(crate) struct MultiFileOptions {
    pub(crate) process: ProcessOptions,
    /// The caller did not select a view or limit. Raw reads bypass this stage.
    pub(crate) char_run: bool,
    pub(crate) no_header: bool,
    pub(crate) jobs: Option<usize>,
    pub(crate) no_ignore: bool,
    pub(crate) analytics_enabled: bool,
    pub(crate) session_id: Option<String>,
}

/// Glob metacharacters recognised by skim.
///
/// Used for detecting glob patterns in user input and for splitting the
/// static directory prefix from the glob suffix in [`glob_walk_root`].
/// Defined once here and re-used in `main.rs::looks_like_file_or_glob`.
pub(crate) const GLOB_METACHARACTERS: &[char] = &['*', '?', '[', '{'];

/// Check if path contains glob pattern characters.
fn has_glob_pattern(path: &str) -> bool {
    path.contains(GLOB_METACHARACTERS)
}

/// An existing literal path follows the plain-path rules, even with glob characters.
/// A broken symlink does not name an existing path.
pub(crate) fn is_glob_arg(arg: &str) -> bool {
    has_glob_pattern(arg) && !Path::new(arg).exists()
}

/// Validate glob pattern to prevent path traversal attacks.
///
/// Absolute Unix paths (`/Users/…`) and Windows drive paths (`C:/…`) are
/// intentionally **allowed** — AI agents and shell users routinely pass fully
/// qualified paths. Only genuinely dangerous patterns are rejected:
///
/// - `..` traversal (escapes the intended subtree)
/// - Windows UNC network paths (`\\server\share`) — not local paths
fn validate_glob_pattern(pattern: &str) -> anyhow::Result<()> {
    // Reject Windows UNC paths (e.g., "\\server\share") — network paths, not local
    if pattern.starts_with("\\\\") {
        anyhow::bail!(
            "Glob pattern cannot use UNC network paths\n\
             Pattern: {}\n\
             Use a local path like '/Users/foo/src/**/*.ts' instead",
            pattern
        );
    }

    // Reject patterns containing .. (parent directory traversal)
    if pattern.contains("..") {
        anyhow::bail!(
            "Glob pattern cannot contain '..' (parent directory traversal)\n\
             Pattern: {}\n\
             This prevents accessing files outside the intended directory",
            pattern
        );
    }

    Ok(())
}

/// Configure an `ignore::WalkBuilder` with gitignore/hidden-file settings.
///
/// When `no_ignore` is false (default), the walker respects `.gitignore`,
/// global gitignore, `.git/info/exclude`, `.ignore` files, and skips hidden
/// files/directories. When true, all ignore rules are disabled.
fn configure_walker(builder: &mut WalkBuilder, no_ignore: bool) {
    let respect_ignore = !no_ignore;
    builder
        .hidden(respect_ignore)
        .git_ignore(respect_ignore)
        .git_global(respect_ignore)
        .git_exclude(respect_ignore)
        .ignore(respect_ignore)
        .parents(respect_ignore)
        .require_git(false)
        .follow_links(false)
        .sort_by_file_path(|a, b| a.cmp(b));
}

/// Extract the static directory prefix and glob override pattern from a user
/// glob pattern.
///
/// The walker needs a root directory to start from and an override pattern
/// to filter files. We split on `/`, taking leading segments that contain no
/// glob metacharacters ([`GLOB_METACHARACTERS`]), and join them as the root.
/// The remainder becomes the override pattern.
///
/// Absolute Unix paths are handled correctly: the leading empty segment from
/// `"/Users/foo/src/**/*.ts".split('/')` is treated as a static segment, so
/// the computed root includes the leading `/`.
///
/// # Examples
///
/// ```text
/// "src/**/*.ts"             -> ("src",            "**/*.ts")
/// "*.ts"                    -> (".",               "*.ts")
/// "src/utils/**/*.ts"       -> ("src/utils",       "**/*.ts")
/// "**/*.ts"                 -> (".",               "**/*.ts")
/// "src/*.rs"                -> ("src",             "*.rs")
/// "/Users/foo/src/**/*.ts"  -> ("/Users/foo/src",  "**/*.ts")
/// "/**/*.ts"                -> ("/",               "**/*.ts")
/// ```
fn glob_walk_root(pattern: &str) -> (&str, &str) {
    let segments: Vec<&str> = pattern.split('/').collect();
    let mut static_count = 0;

    for segment in &segments {
        if segment.contains(GLOB_METACHARACTERS) {
            break;
        }
        static_count += 1;
    }

    if static_count == 0 {
        // First segment itself contains glob chars (e.g. "**/*.ts", "*.ts")
        (".", pattern)
    } else if static_count == segments.len() {
        // All segments are static (no glob metacharacters). Treat the
        // entire pattern as a root with a match-everything glob. This is
        // defensive -- callers are expected to verify glob chars exist
        // before calling, but we must not panic on unexpected input.
        (pattern, "**")
    } else {
        // Find the byte offset where the glob portion starts.
        // For absolute paths like "/Users/foo/src/**/*.ts":
        //   segments = ["", "Users", "foo", "src", "**", "*.ts"]
        //   static_count = 4  (segments 0..4 have no glob chars)
        //   root = "/Users/foo/src" (len=14)
        //
        // The formula: sum of static segment lengths + (static_count - 1) separators
        // gives the end index of the last static segment in the original string.
        // For absolute paths the leading "" segment has len=0, so the leading "/" is
        // captured as the separator between segment 0 and segment 1.
        let root_end: usize = segments[..static_count]
            .iter()
            .map(|s| s.len())
            .sum::<usize>()
            + static_count
            - 1; // account for the '/' separators between segments

        // Edge case: absolute path whose first glob char appears right after the
        // leading slash (e.g. "/**/*.ts").
        //   segments = ["", "**", "*.ts"], static_count = 1
        //   root_end = 0 + 1 - 1 = 0  =>  pattern[..0] = ""  (wrong — should be "/")
        // Handle by checking if root_end would produce an empty slice for an absolute
        // path: in that case return "/" as the root.
        let root = if root_end == 0 && pattern.starts_with('/') {
            "/"
        } else {
            &pattern[..root_end]
        };

        let rest = &pattern[root_end + 1..]; // skip the '/' separator
        (root, rest)
    }
}

/// Return the `--no-ignore` hint if the caller requests it. Otherwise, return an empty string.
fn no_ignore_hint(show_hint: bool) -> &'static str {
    if show_hint {
        "\nHint: Files may be excluded by .gitignore. Use --no-ignore to include all files."
    } else {
        ""
    }
}

/// On a miss, check the same file predicate with ignore rules off.
/// Check one extra entry for exhaustion, not for a match. Report the cap only
/// if it left entries unchecked. The walker does not follow links.
fn probe_no_ignore_hint(
    root: &Path,
    no_ignore: bool,
    matches_file: impl Fn(&DirEntry) -> bool,
) -> Cow<'static, str> {
    if no_ignore {
        return Cow::Borrowed("");
    }

    const MAX_PROBE_ENTRIES: usize = 10_000;
    let mut builder = WalkBuilder::new(root);
    configure_walker(&mut builder, true);
    let mut entries = builder.build();
    let found = entries
        .by_ref()
        .take(MAX_PROBE_ENTRIES)
        .filter_map(Result::ok)
        .any(|entry| matches_file(&entry));
    if found {
        Cow::Borrowed(no_ignore_hint(true))
    } else if entries.next().is_some() {
        Cow::Owned(format!(
            "\nIgnore check stopped after {MAX_PROBE_ENTRIES} entries. Use --no-ignore to include all files."
        ))
    } else {
        Cow::Borrowed("")
    }
}

type Counter<'a> = dyn Fn(&str) -> Option<usize> + Sync + 'a;
type Transform<'a> = dyn Fn(&Path, ProcessOptions) -> anyhow::Result<ProcessResult> + Sync + 'a;

struct RunFile<'a> {
    path: &'a Path,
    prefix: String,
    pass_1: &'a ProcessResult,
}

#[derive(Clone, Copy)]
struct Limits {
    fit: usize,
    rung: usize,
    cut: usize,
}

impl Limits {
    fn uniform(n: usize) -> Self {
        Self {
            fit: n,
            rung: n,
            cut: n,
        }
    }
}

#[derive(Clone, Copy)]
struct RunStage {
    budget: RunBudget,
    limits: Limits,
}

impl RunStage {
    /// Only character runs reserve different amounts at each stage.
    fn new(budget: RunBudget, char_limits: impl FnOnce(usize) -> Limits) -> Self {
        let limits = match budget {
            RunBudget::Tokens(n) => Limits::uniform(n),
            RunBudget::Chars(limit) => char_limits(limit),
        };
        debug_assert!(limits.cut <= limits.rung && limits.rung <= limits.fit);
        Self { budget, limits }
    }
}

#[derive(Clone, Copy)]
enum RungKind {
    Probe,
    CutBase,
}

struct RungSet<'a> {
    pieces: Vec<Piece<'a>>,
    differing: Vec<bool>,
    kept_pass_1: Vec<bool>,
    complete: bool,
    is_empty: bool,
}

struct RunSelection {
    output: String,
    bodies: Vec<PlannedBody>,
    mode: Mode,
    requested: Mode,
    differing: Vec<bool>,
    kept_pass_1: Vec<bool>,
    omitted: usize,
}

impl RunSelection {
    fn changed(&self) -> bool {
        self.mode != self.requested || self.omitted > 0 || self.bodies.iter().any(|b| b.cut)
    }
}

impl RungSet<'_> {
    fn fitting(&self, budget: RunBudget, n: usize, count: &Counter<'_>) -> Option<String> {
        self.complete
            .then(|| crate::run_budget::set_fits(&self.pieces, budget, n, count))
            .flatten()
    }

    fn accept(self, output: String, mode: Mode, requested: Mode) -> RunSelection {
        RunSelection {
            output,
            bodies: self
                .pieces
                .into_iter()
                .map(|p| p.body.into_planned())
                .collect(),
            mode,
            requested,
            differing: self.differing,
            kept_pass_1: self.kept_pass_1,
            omitted: 0,
        }
    }
}

fn pass_one_set<'a>(files: &[RunFile<'a>], budget: RunBudget, count: &Counter<'_>) -> RungSet<'a> {
    RungSet {
        pieces: files
            .par_iter()
            .enumerate()
            .map(|(idx, f)| {
                make_piece(
                    f.prefix.clone(),
                    Cow::Borrowed(&f.pass_1.output),
                    CutRule::Never,
                    budget,
                    files.get(idx + 1).map(|next| next.prefix.as_str()),
                    count,
                )
            })
            .collect(),
        differing: files.iter().map(|f| f.pass_1.view_differs).collect(),
        kept_pass_1: vec![false; files.len()],
        complete: true,
        is_empty: false,
    }
}

/// Whether each body needs its `// path` header. Two or more files always need
/// it. One file needs it if the user typed a folder or a glob, because the
/// command then does not name the file. A `rewritten` command names its own
/// files: `cat a` prints no header, and its notice does not name one.
fn headers_apply(paths: &[PathBuf], typed: &[String], rewritten: bool) -> bool {
    match paths {
        [only] => !rewritten && !typed.iter().any(|arg| Path::new(arg) == only),
        _ => true,
    }
}

/// The index is in all results, not just successes. A failed first file still
/// leaves the separator before the next header, as in the streaming path.
/// Escape control characters, so a path cannot add another header line or hide
/// a part of its name.
fn piece_prefix(idx: usize, path: &Path, show_headers: bool) -> String {
    if !show_headers {
        return String::new();
    }
    let path = path.to_string_lossy();
    let mut name = String::with_capacity(path.len());
    for ch in path.chars() {
        if ch.is_ascii_control() {
            name.extend(ch.escape_default());
        } else {
            name.push(ch);
        }
    }
    let separator = if idx > 0 { "\n" } else { "" };
    format!("{separator}// {}\n", escape_text(&name))
}

/// Write the exact string whose joined count passed. Do not assemble it again.
fn write_run(writer: &mut impl Write, candidate: &str) -> io::Result<()> {
    writer.write_all(candidate.as_bytes())
}

fn note_probe_count(cost: usize, n: usize, sum: &AtomicUsize, stop: &AtomicBool) {
    let added = cost.min(n.saturating_add(1));
    let previous = sum.fetch_add(added, Ordering::Relaxed);
    if cost > n || previous.saturating_add(added) > n.saturating_mul(RUN_SUM_STOP_FACTOR) {
        stop.store(true, Ordering::Relaxed);
    }
}

/// Counts add for Unicode scalar values, but not across token boundaries.
fn piece_count(prefix: &str, body: &str, budget: RunBudget, count: &Counter<'_>) -> usize {
    match budget {
        RunBudget::Chars(_) => prefix.chars().count().saturating_add(body.chars().count()),
        RunBudget::Tokens(_) => count(&(prefix.to_owned() + body)).unwrap_or(usize::MAX),
    }
}

/// How the planner can shorten a body that is over its share.
enum CutRule {
    /// Show the body whole, or do not show the file.
    Never,
    /// Cut whole lines.
    Lines {
        language: Option<Language>,
        bound: LineBound,
    },
}

/// What a `--max-lines` or `--last-lines` bound hides from a view.
enum LineBound {
    /// No bound applies, or the full view is inside the bound.
    Nothing,
    /// `--max-lines`. The bounded view can have gaps, so a cut of it can not
    /// count its hidden lines. A cut starts from this text instead.
    Head(ViewHead),
    /// `--last-lines`.
    Tail(ViewTail),
}

/// The largest floor of a `--last-lines` body that shows its last line. A longer
/// last line gives way to a marker, so that one file can not hide all the others.
/// It does not depend on N, so a larger N never shows fewer files. Chosen default,
/// not measured.
const MAX_LAST_LINE_FLOOR: usize = 100;

/// The floor includes a separator when its whole body or marker needs one.
fn make_piece<'a>(
    prefix: String,
    output: Cow<'a, str>,
    rule: CutRule,
    budget: RunBudget,
    next_prefix: Option<&str>,
    count: &Counter<'_>,
) -> Piece<'a> {
    let cost = piece_count(&prefix, &output, budget, count);
    let boundary = body_boundary(next_prefix, budget);
    let join = |text: &str| {
        boundary.map_or(0, |prefix| {
            piece_separator(text.as_bytes().last().copied(), prefix).len()
        })
    };
    let whole_floor = cost.saturating_add(join(&output));
    let CutRule::Lines { language, bound } = rule else {
        return Piece {
            prefix,
            body: Body::Fixed(output),
            cut_language: None,
            head: None,
            tail: None,
            count: cost,
            floor: whole_floor,
        };
    };
    let chars = matches!(budget, RunBudget::Chars(_));
    let raw = language.is_none();
    let (total, head, tail) = match bound {
        LineBound::Nothing => (view_lines(&output, language).count(), None, None),
        LineBound::Head(head) => (head.total, Some(head), None),
        LineBound::Tail(tail) => (tail.total, None, Some(tail)),
    };
    // Raw cuts keep the hint and always end the marker with a newline.
    let mut marker = elision_marker_line(
        language,
        total,
        ElidedSide::Truncated,
        raw.then_some(ELISION_HINT),
    );
    if raw || (chars && output.ends_with('\n')) {
        marker.push('\n');
    }
    let marker_floor = piece_count(&prefix, &marker, budget, count).saturating_add(join(&marker));
    // The reader asked for the end of the file, so the last line goes before one
    // more file.
    let cut_floor = tail
        .as_ref()
        .and_then(|tail| {
            let last = tail.last(language, 1).shown(language);
            let floor = count(&prefix)?
                .saturating_add(count(&last)?)
                .saturating_add(join(&last));
            (floor <= MAX_LAST_LINE_FLOOR).then_some(floor)
        })
        .unwrap_or(marker_floor);
    Piece {
        prefix,
        body: Body::Whole(output),
        cut_language: language,
        head,
        tail,
        count: cost,
        floor: whole_floor.min(cut_floor),
    }
}

/// Keep at most the text that fits N of each file, so that a run does not hold every
/// file in memory. A borrowed raw body holds nothing. A pre-cut is transient: only the
/// plain transform above it can enter cache.
fn precut_piece<'a>(
    mut piece: Piece<'a>,
    n: usize,
    budget: RunBudget,
    count: &Counter<'_>,
) -> Piece<'a> {
    let language = piece.cut_language;
    let Body::Whole(text) = &piece.body else {
        return piece;
    };
    if language.is_none() && matches!(text, Cow::Borrowed(_)) {
        return piece;
    }
    let body_count = count(text).unwrap_or(usize::MAX);
    if body_count <= n {
        return piece;
    }
    let fits = |s: &str| count(s).is_some_and(|cost| cost <= n);
    let (total_view_lines, kept, marker, tail) = if let Some(tail) = &piece.tail {
        match tail.cut(language, fits) {
            Some(cut) => (tail.total, cut.shown(language), String::new(), Some(cut)),
            None => (tail.total, String::new(), tail.marker_only(language), None),
        }
    } else {
        let (base, total) = piece.cut_base(text);
        let total = total.unwrap_or_else(|| view_lines(base, language).count());
        let mut kept = match language {
            Some(language) => truncate_with_count_source(
                base,
                language,
                core_cut_share(budget, base, n),
                |s| count(s).unwrap_or(usize::MAX),
                Some(body_count),
                Some(ELISION_HINT),
                TruncationCountSource::SourceTotal(total),
            )
            .unwrap_or_else(|_| {
                elision_marker_line(Some(language), total, ElidedSide::Truncated, None)
            }),
            None => raw_line_cut_of(base, None, Some(total), 0, fits),
        };
        let marker = kept.split_off(cut_content(&kept, language.is_none()).len());
        (total, kept, marker, None)
    };
    let shown = format!("{kept}{marker}");
    piece.count = piece_count(&piece.prefix, &shown, budget, count);
    piece.body = Body::PreCut {
        marked_count: count(&shown).unwrap_or(usize::MAX),
        kept: kept.into_boxed_str().into_string(),
        marker,
        total_view_lines,
    };
    piece.head = None;
    piece.tail = tail;
    piece
}

/// The body that a token run shows for a file with no view at this rung.
///
/// `emptied` files show their next fuller view, and at last the raw text, as
/// `cascade_for_token_budget` does for one file. A file with no language or
/// with a failed transform shows the requested view. No body comes from
/// pass 1: that body depends on N, so a larger N could make it too large for
/// the run (#760).
fn fuller_view(
    file: &RunFile<'_>,
    rung: Mode,
    emptied: bool,
    opts: ProcessOptions,
    transform: &Transform<'_>,
) -> Option<(Mode, ProcessResult)> {
    let view = |mode| {
        transform(file.path, ProcessOptions { mode, ..opts })
            .ok()
            .filter(|pr| !pr.output.trim().is_empty())
            .map(|pr| (mode, pr))
    };
    if !emptied {
        return view(opts.mode);
    }
    opts.mode
        .cascade_from_here()
        .iter()
        .rev()
        .skip_while(|&&mode| mode != rung)
        .skip(1)
        .copied()
        .chain([Mode::Full])
        .find_map(view)
}

/// Compare the view of `path` with the same view without its line bound.
fn line_bound(
    path: &Path,
    mode: Mode,
    language: Option<Language>,
    opts: ProcessOptions,
    transform: &Transform<'_>,
) -> LineBound {
    let Some(limit) = opts.trunc.max_lines.or(opts.trunc.last_lines) else {
        return LineBound::Nothing;
    };
    let trunc = crate::cascade::TruncationOptions {
        max_lines: None,
        last_lines: None,
        ..opts.trunc
    };
    let full_opts = ProcessOptions {
        mode,
        trunc,
        ..opts
    };
    let Ok(full) = transform(path, full_opts) else {
        return LineBound::Nothing;
    };
    let text = full.output;
    let total = view_lines(&text, language).count();
    if total <= limit {
        return LineBound::Nothing;
    }
    // The marker is one of the `limit` lines. A limit of one shows one line and
    // the marker, as `--max-lines 1` does.
    let keep = limit.saturating_sub(1).max(1);
    if opts.trunc.max_lines.is_none() {
        return LineBound::Tail(ViewTail::of(text, language, keep));
    }
    let end = view_lines(&text, language).take(keep).map(str::len).sum();
    // A copy, because `String::truncate` keeps the memory of the whole file.
    LineBound::Head(ViewHead {
        text: text[..end].to_owned(),
        total,
    })
}

/// Keep pass 1, at most two probes (about 2N each plus one in-flight body per
/// worker), one cut base, and one transient file per worker. Rungs of a
/// character run borrow retained pass-1 bodies until the planner selects or
/// cuts them. Rungs of a token run make a [`fuller_view`] instead.
fn run_rung<'a>(
    files: &[RunFile<'a>],
    mode: Mode,
    kind: RungKind,
    stage: RunStage,
    opts: ProcessOptions,
    transform: &Transform<'_>,
    count: &Counter<'_>,
) -> RungSet<'a> {
    let n = match kind {
        RungKind::Probe => stage.limits.rung,
        RungKind::CutBase => stage.limits.cut,
    };
    let tokens = matches!(stage.budget, RunBudget::Tokens(_));
    debug_assert!(tokens || opts.trunc.max_lines.or(opts.trunc.last_lines).is_none());
    let stop = AtomicBool::new(false);
    let sum = AtomicUsize::new(0);
    let workers: Vec<_> = files
        .par_iter()
        .enumerate()
        .map(|(idx, file)| {
            let language = opts
                .explicit_lang
                .or_else(|| detect_language_from_path(file.path));
            let mut plain_opts = opts;
            plain_opts.trunc.token_budget = None;
            plain_opts.show_stats = false;
            let mut rung_opts = plain_opts;
            rung_opts.mode =
                if language.is_some_and(|l| l.is_serde_based()) && serde_rungs(mode).len() == 1 {
                    Mode::Structure
                } else {
                    mode
                };
            let rung = language.and_then(|_| transform(file.path, rung_opts).ok());
            let emptied = rung.as_ref().is_some_and(|pr| {
                !file.pass_1.output.trim().is_empty() && pr.output.trim().is_empty()
            });
            let kept_pass_1 = rung.is_none() || emptied;
            let (view_mode, view) = match rung {
                Some(pr) if !emptied => (rung_opts.mode, Some(pr)),
                _ => tokens
                    .then(|| fuller_view(file, mode, emptied, plain_opts, transform))
                    .flatten()
                    .map_or((opts.mode, None), |(mode, pr)| (mode, Some(pr))),
            };
            let (output, differs) = view.map_or(
                (
                    Cow::Borrowed(file.pass_1.output.as_str()),
                    file.pass_1.view_differs,
                ),
                |pr| (Cow::Owned(pr.output), pr.view_differs),
            );
            let is_empty = file.pass_1.output.trim().is_empty() || emptied;
            // Every worker transforms even after the stop, so emptiness is complete
            // and independent of the pool size. Dropped bodies cannot pass fitting.
            if matches!(kind, RungKind::Probe) && stop.load(Ordering::Relaxed) {
                return (None, differs, kept_pass_1, is_empty);
            }
            let bound = line_bound(file.path, view_mode, language, plain_opts, transform);
            let mut piece = make_piece(
                file.prefix.clone(),
                output,
                CutRule::Lines { language, bound },
                stage.budget,
                files.get(idx + 1).map(|next| next.prefix.as_str()),
                count,
            );
            if matches!(kind, RungKind::Probe) {
                note_probe_count(piece.count, n, &sum, &stop);
                if stop.load(Ordering::Relaxed) {
                    return (None, differs, kept_pass_1, is_empty);
                }
            } else {
                piece = precut_piece(piece, n, stage.budget, count);
            }
            (Some(piece), differs, kept_pass_1, is_empty)
        })
        .collect();
    let is_empty = workers.iter().all(|(_, _, _, empty)| *empty);
    let mut set = RungSet {
        pieces: Vec::with_capacity(files.len()),
        differing: Vec::with_capacity(files.len()),
        kept_pass_1: Vec::with_capacity(files.len()),
        complete: true,
        is_empty,
    };
    for (piece, differs, kept, _) in workers {
        if let Some(piece) = piece {
            set.pieces.push(piece);
        } else {
            set.complete = false;
        }
        set.differing.push(differs);
        set.kept_pass_1.push(kept);
    }
    set
}

/// The declarations that the signatures and types rungs of a whole run keep:
/// the sum over its files (#683). A file with no count (no language, a data
/// format, a read or parse failure) adds nothing.
fn run_kept_declarations(files: &[RunFile<'_>], opts: ProcessOptions) -> KeptDeclarations {
    let none = KeptDeclarations {
        signatures: 0,
        types: 0,
    };
    files
        .par_iter()
        .map(|file| {
            // `run_rung` makes a rung only for a file with this language.
            let rung_language = opts
                .explicit_lang
                .or_else(|| detect_language_from_path(file.path))?;
            // The transform tries the extension first, as `transform_file` does.
            let language = detect_language_from_path(file.path).unwrap_or(rung_language);
            let source = crate::process::read_source(file.path).ok()?;
            rskim_core::kept_declarations(&source, language, file.path)
        })
        .map(|kept| kept.map_or(none, rung_declarations))
        .reduce(
            || none,
            |a, b| KeptDeclarations {
                signatures: a.signatures + b.signatures,
                types: a.types + b.types,
            },
        )
}

/// The declarations that each rung keeps of one file. A rung whose view of the
/// file is empty keeps the pass-1 body of the file (`run_rung`), and that body
/// holds the declarations of the other view: a file with no callables keeps its
/// types in the signatures rung, and a file with no types keeps its signatures
/// in the types rung.
fn rung_declarations(kept: KeptDeclarations) -> KeptDeclarations {
    let KeptDeclarations { signatures, types } = kept;
    KeptDeclarations {
        signatures: if signatures == 0 { types } else { signatures },
        types: if types == 0 { signatures } else { types },
    }
}

fn select_run(
    files: &[RunFile<'_>],
    stage: RunStage,
    opts: ProcessOptions,
    transform: &Transform<'_>,
    count: &Counter<'_>,
) -> anyhow::Result<RunSelection> {
    let Limits { fit, rung, cut } = stage.limits;
    let pass_1 = pass_one_set(files, stage.budget, count);
    if let Some(output) = pass_1.fitting(stage.budget, fit, count) {
        return Ok(pass_1.accept(output, opts.mode, opts.mode));
    }
    drop(pass_1);
    let mut accepted = None;
    let walked = walk_rungs(
        &opts.mode.cascade_from_here()[1..],
        &opts.trunc,
        |cfg| {
            Ok(Some(run_rung(
                files,
                cfg.mode,
                RungKind::Probe,
                stage,
                opts,
                transform,
                count,
            )))
        },
        |set| set.is_empty,
        |_, set| {
            accepted = set.fitting(stage.budget, rung, count);
            accepted.is_some()
        },
        prefers_types(opts.mode, || Some(run_kept_declarations(files, opts))),
    )?;
    let (mode, base) = match walked {
        RungWalk::Fits { mode, rung } => {
            // The fit callback stores the exact counted string.
            let output =
                accepted.ok_or_else(|| anyhow::anyhow!("Run fit has no accepted output"))?;
            return Ok(rung.accept(output, mode, opts.mode));
        }
        RungWalk::NoneFits { mode, rung } if rung.complete => (mode, rung),
        RungWalk::NoneFits { mode, .. } => (
            mode,
            run_rung(
                files,
                mode,
                RungKind::CutBase,
                stage,
                opts,
                transform,
                count,
            ),
        ),
        RungWalk::AllEmpty | RungWalk::NoOutput => (
            opts.mode,
            run_rung(
                files,
                opts.mode,
                RungKind::CutBase,
                stage,
                opts,
                transform,
                count,
            ),
        ),
    };
    let plan = match stage.budget {
        RunBudget::Tokens(_) => plan_cut(&base.pieces, cut, count),
        RunBudget::Chars(_) => plan_char_cut(&base.pieces, cut, count),
    };
    Ok(RunSelection {
        output: plan.output,
        bodies: plan.bodies,
        omitted: plan.omitted,
        mode,
        requested: opts.mode,
        differing: base.differing,
        kept_pass_1: base.kept_pass_1,
    })
}

type FileResults<'a> = Vec<(&'a PathBuf, anyhow::Result<ProcessResult>)>;

fn final_results<'a>(
    results: FileResults<'a>,
    selected: &mut RunSelection,
    opts: ProcessOptions,
    count: &Counter<'_>,
) -> FileResults<'a> {
    let changed = selected.changed();
    let mut shown = selected.bodies.iter_mut().enumerate();
    let results: FileResults<'_> = results
        .into_iter()
        .filter_map(|(path, result)| {
            let mut pr = match result {
                Ok(pr) => pr,
                Err(e) => return Some((path, Err(e))),
            };
            let (idx, body) = shown.next()?;
            if let Some(replacement) = body.replacement.take() {
                pr.output = replacement;
            }
            pr.view_differs = selected.differing[idx] || body.cut;
            if changed {
                // Cached counts describe a plain rung, not the shown body.
                pr.transformed_tokens = None;
                pr.served = None;
            }
            Some((path, Ok(pr)))
        })
        .collect();
    if changed && opts.show_stats {
        results
            .into_par_iter()
            .map(|(path, result)| {
                (
                    path,
                    result.map(|mut pr| {
                        pr.transformed_tokens = count(&pr.output);
                        pr
                    }),
                )
            })
            .collect()
    } else {
        results
    }
}

fn notice_chars(notice: Option<&EmittedNotice>) -> usize {
    notice.map_or(0, |notice| notice.line().chars().count())
}

fn widest_run_notice(modes: &[Mode], facts: RunNoticeFacts<'_>) -> usize {
    modes
        .iter()
        .map(|&served| {
            run_view_marker(&RunNoticeFacts { served, ..facts })
                .line()
                .chars()
                .count()
        })
        .max()
        .unwrap_or(0)
}

/// A cut can occur between any two files. Use the two widest display paths,
/// not the raw filesystem paths, to reserve the path clauses.
fn longest_display_paths<'a>(files: &[RunFile<'a>]) -> [Option<&'a Path>; 2] {
    let mut longest = [(0, None); 2];
    for file in files {
        let chars = display_path(file.path).chars().count();
        if chars >= longest[0].0 {
            longest[1] = longest[0];
            longest[0] = (chars, Some(file.path));
        } else if chars >= longest[1].0 {
            longest[1] = (chars, Some(file.path));
        }
    }
    longest.map(|(_, path)| path)
}

/// The facts of a run that its aggregate view notice states besides the counts.
#[derive(Clone, Copy)]
struct NoticeOrigin<'a> {
    /// The command that a hook rewrote into this run (`SKIM_REWRITTEN_FROM`).
    tool: Option<&'a str>,
    /// Every hook-rewritten read of two or more files (`cat a b`, `head -N a b`,
    /// `tail -N a b`) prints a `// path` header before each file. `cat` prints
    /// no header, and `head` and `tail` print `==> a <==`. So the view differs
    /// from raw also when every body is raw. The notice names the headers and
    /// keeps the exact body count.
    headers_added: bool,
}

impl<'a> NoticeOrigin<'a> {
    fn new(tool: Option<&'a str>, show_headers: bool) -> Self {
        Self {
            tool,
            headers_added: show_headers && tool.is_some(),
        }
    }

    /// The aggregate notice. The charge in [`char_limits`] and the printed
    /// line in [`printed_notice`] both come from here.
    fn aggregate(self, mode: Mode, differing: usize, total_paths: usize) -> Option<EmittedNotice> {
        emitted_notice_cost(
            self.tool,
            mode.name(),
            differing,
            total_paths,
            self.headers_added,
        )
    }

    /// The aggregate notice of a run that shows its pass-1 bodies, named by the
    /// views those bodies serve (#681). One view keeps [`Self::aggregate`];
    /// two or more get one clause each.
    fn aggregate_views(
        self,
        requested: Mode,
        views: &[(Mode, usize)],
        differing: usize,
        total_paths: usize,
    ) -> Option<EmittedNotice> {
        match views {
            [] => self.aggregate(requested, differing, total_paths),
            [(mode, _)] => self.aggregate(*mode, differing, total_paths),
            _ => {
                let named: Vec<(&str, usize)> =
                    views.iter().map(|&(mode, n)| (mode.name(), n)).collect();
                Some(emitted_views_notice(
                    self.tool,
                    requested.name(),
                    &named,
                    total_paths,
                    self.headers_added,
                ))
            }
        }
    }
}

/// The views that the changed pass-1 bodies serve, with their file counts, in
/// mode order. `--tokens` steps each file down on its own (#681), so a run
/// whose total fits can show bodies of several views.
fn served_views(requested: Mode, files: &[RunFile<'_>]) -> Vec<(Mode, usize)> {
    Mode::Full
        .cascade_from_here()
        .iter()
        .filter_map(|&mode| {
            let n = files
                .iter()
                .filter(|f| {
                    f.pass_1.view_differs && f.pass_1.token_mode.unwrap_or(requested) == mode
                })
                .count();
            (n > 0).then_some((mode, n))
        })
        .collect()
}

/// Pass 1 charges its exact aggregate notice. Rungs do not reserve the cut
/// clauses: a long path must not force a cheaper rung if the rung fits as is.
fn char_limits(
    origin: NoticeOrigin<'_>,
    mode: Mode,
    pass_1_differing: usize,
    total_paths: usize,
    files: &[RunFile<'_>],
    limit: usize,
) -> Limits {
    let available = limit.saturating_sub(1);
    let aggregate = origin.aggregate(mode, pass_1_differing, total_paths);
    let fit = available.saturating_sub(notice_chars(aggregate.as_ref()));
    let total = files.len();
    let facts = RunNoticeFacts {
        budget: RunBudget::Chars(limit),
        requested: mode,
        served: mode,
        differing: total,
        total,
        cut: 0,
        omitted: 0,
        kept_pass_1: 0,
        last_shown: None,
        first_omitted: None,
    };
    let rungs = mode.cascade_from_here();
    let rung = available
        .saturating_sub(widest_run_notice(&rungs[1..], facts))
        .min(fit);
    let [first_omitted, last_shown] = longest_display_paths(files);
    let cut_facts = RunNoticeFacts {
        cut: total,
        omitted: total,
        last_shown,
        first_omitted,
        ..facts
    };
    let cut = available
        .saturating_sub(widest_run_notice(rungs, cut_facts))
        .min(rung);
    Limits { fit, rung, cut }
}

/// A run notice replaces the aggregate notice. Neither is charged to a batch row.
/// `views` are the views the shown bodies serve ([`served_views`]); an empty
/// slice names `mode`, the requested mode.
fn printed_notice(
    changed_run: Option<RunNoticeFacts<'_>>,
    origin: NoticeOrigin<'_>,
    mode: Mode,
    views: &[(Mode, usize)],
    differing: usize,
    total_paths: usize,
) -> Option<EmittedNotice> {
    match changed_run {
        Some(facts) => Some(run_view_marker(&facts)),
        None => origin.aggregate_views(mode, views, differing, total_paths),
    }
}

fn run_notice_facts<'a>(
    selection: &RunSelection,
    files: &[RunFile<'a>],
    budget: RunBudget,
) -> RunNoticeFacts<'a> {
    let shown = selection.bodies.len();
    debug_assert!(
        shown <= selection.differing.len()
            && selection.differing.len() == selection.kept_pass_1.len(),
        "Run body metadata must cover the shown prefix"
    );
    RunNoticeFacts {
        budget,
        requested: selection.requested,
        served: selection.mode,
        differing: selection
            .bodies
            .iter()
            .enumerate()
            .filter(|(idx, body)| selection.differing[*idx] || body.cut)
            .count(),
        total: files.len(),
        cut: selection.bodies.iter().filter(|body| body.cut).count(),
        omitted: selection.omitted,
        kept_pass_1: selection.kept_pass_1[..shown]
            .iter()
            .filter(|&&kept| kept)
            .count(),
        last_shown: shown
            .checked_sub(1)
            .and_then(|idx| files.get(idx))
            .map(|f| f.path),
        first_omitted: files.get(shown).map(|f| f.path),
    }
}

fn run_fits(stdout: &str, notice: Option<&EmittedNotice>) -> bool {
    within_output_limit(stdout.chars().count().saturating_add(notice_chars(notice)))
}

struct RunReport {
    selection: RunSelection,
    notice: Option<EmittedNotice>,
    total: usize,
    differing: usize,
}

/// Seal the exact output and notice before either is written. If a character
/// plan exceeds its reserve, keep the omitted-file count and fail closed.
fn seal_run(
    mut selection: RunSelection,
    files: &[RunFile<'_>],
    budget: RunBudget,
    origin: NoticeOrigin<'_>,
    total_paths: usize,
) -> RunReport {
    let requested = selection.requested;
    // An unchanged run shows each pass-1 body, in the view its own token
    // cascade chose (#681).
    let views = served_views(requested, files);
    let render = |facts: RunNoticeFacts<'_>, changed: bool| {
        printed_notice(
            changed.then_some(facts),
            origin,
            requested,
            &views,
            facts.differing,
            total_paths,
        )
    };
    let mut facts = run_notice_facts(&selection, files, budget);
    let mut notice = render(facts, selection.changed());
    if matches!(budget, RunBudget::Chars(_)) && !run_fits(&selection.output, notice.as_ref()) {
        selection.bodies.clear();
        selection.omitted = files.len();
        selection.mode = requested;
        selection.output = run_trailer_line(0, files.len()).unwrap_or_default();
        facts = run_notice_facts(&selection, files, budget);
        notice = render(facts, selection.changed());
        if !run_fits(&selection.output, notice.as_ref()) {
            facts.first_omitted = None;
            notice = render(facts, selection.changed());
            // The trailer and path-free notice must fit the strict run limit.
            debug_assert!(run_fits(&selection.output, notice.as_ref()));
        }
    }
    RunReport {
        selection,
        notice,
        total: facts.total,
        differing: facts.differing,
    }
}

/// All counts for pass 1, rungs, cuts and final stats stay in this pool.
/// Analytics without stats still tokenizes after the stdout flush, in its
/// registered background thread.
fn prepare_results<'a>(
    paths: &'a [PathBuf],
    opts: ProcessOptions,
    show_headers: bool,
    budget: Option<RunBudget>,
    origin: NoticeOrigin<'_>,
    plan_count: &Counter<'_>,
    stats_count: &Counter<'_>,
) -> anyhow::Result<(FileResults<'a>, Option<RunReport>)> {
    let processed: FileResults<'_> = paths
        .par_iter()
        .map(|path| (path, process_file(path, opts)))
        .collect();
    let Some(budget) = budget else {
        return Ok((processed, None));
    };
    let files: Vec<_> = processed
        .iter()
        .enumerate()
        .filter_map(|(idx, (path, result))| {
            result.as_ref().ok().map(|pr| RunFile {
                path,
                prefix: piece_prefix(idx, path, show_headers),
                pass_1: pr,
            })
        })
        .collect();
    let stage = RunStage::new(budget, |limit| {
        let differing = files.iter().filter(|f| f.pass_1.view_differs).count();
        char_limits(origin, opts.mode, differing, paths.len(), &files, limit)
    });
    let selection = select_run(&files, stage, opts, &process_file, plan_count)?;
    let mut report = seal_run(selection, &files, budget, origin, paths.len());
    let results = final_results(processed, &mut report.selection, opts, stats_count);
    Ok((results, Some(report)))
}

/// Process multiple files with parallel processing via rayon.
///
/// Used by glob, directory, and explicit multi-file inputs. Handles parallel
/// execution, error aggregation, and accumulated token statistics.
///
/// `typed` holds the arguments that can name a file. It is empty for one folder
/// or one glob ([`headers_apply`] reads it).
///
/// Precondition: `paths` must be non-empty. Callers should validate and
/// produce a descriptive error (with `--no-ignore` hint) before calling.
#[allow(clippy::disallowed_methods)] // Multi-file streaming output; may span thousands of files, streaming handle required
fn process_files(
    paths: Vec<PathBuf>,
    typed: &[String],
    options: MultiFileOptions,
) -> anyhow::Result<()> {
    debug_assert!(
        !paths.is_empty(),
        "BUG: process_files called with empty paths"
    );
    let total_paths = paths.len();
    let process_options = options.process;
    let budget = process_options
        .trunc
        .token_budget
        .filter(|_| run_budget_applies(&process_options))
        .map(RunBudget::Tokens)
        .or_else(|| {
            (options.char_run && process_options.batch)
                .then_some(RunBudget::Chars(MAX_STDOUT_CHARS))
        });
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(options.jobs.unwrap_or(0))
        .build()?;
    let token_count = |s: &str| crate::tokens::count_tokens(s).ok();
    let char_count = |s: &str| Some(s.chars().count());
    let plan_count: &Counter<'_> = match budget {
        Some(RunBudget::Chars(_)) => &char_count,
        _ => &token_count,
    };
    let tool = crate::output::rewrite_origin();
    let show_headers = !options.no_header && headers_apply(&paths, typed, tool.is_some());
    let origin = NoticeOrigin::new(tool.as_deref(), show_headers);
    let (results, run) = pool.install(|| {
        prepare_results(
            &paths,
            process_options,
            show_headers,
            budget,
            origin,
            plan_count,
            &token_count,
        )
    })?;

    // The one run notice goes to stderr BEFORE any stdout byte. An agent
    // harness that joins both streams in write order and shows only the start
    // of a large output (Claude Code keeps the first 2 KB of a Bash output of
    // about 30 KB or more) then still shows it; written last, it fell in the
    // hidden tail. Every input of the notice is sealed here: the results are
    // all processed, and a budgeted run sealed its notice in `seal_run`.
    // A run where every file failed prints no notice and fails below.
    let view_differs_total = results
        .iter()
        .filter(|(_, result)| result.as_ref().is_ok_and(|pr| pr.view_differs))
        .count();
    let any_success = match &run {
        Some(run) => run.total > 0,
        None => results.iter().any(|(_, result)| result.is_ok()),
    };
    let notice = match &run {
        Some(run) => {
            debug_assert_eq!(run.differing, view_differs_total);
            run.notice.clone()
        }
        None => printed_notice(
            None,
            origin,
            process_options.mode,
            &[],
            view_differs_total,
            total_paths,
        ),
    };
    if let Some(notice) = notice.filter(|_| any_success) {
        let _ = write!(io::stderr().lock(), "{}", notice.line());
    }

    let stdout = io::stdout();
    let mut writer = BufWriter::new(stdout.lock());

    let mut success_count = 0;
    let mut error_count = 0;
    let mut guardrail_count = 0usize;
    let mut view_differs_count = 0usize;
    let mut measured_files = 0;
    let mut total_original_tokens = 0usize;
    let mut total_transformed_tokens = 0usize;

    if let Some(run) = &run {
        write_run(&mut writer, &run.selection.output)?;
    }
    let mut last_byte = None;
    for (idx, (path, result)) in results.iter().enumerate() {
        match result {
            Ok(process_result) => {
                if run.is_none() {
                    let prefix = piece_prefix(idx, path, show_headers);
                    let body = process_result.output.as_bytes();
                    let separator = piece_separator(last_byte, &prefix);
                    writer.write_all(separator.as_bytes())?;
                    writer.write_all(prefix.as_bytes())?;
                    writer.write_all(body)?;
                    last_byte = body
                        .last()
                        .copied()
                        .or_else(|| prefix.as_bytes().last().copied())
                        .or_else(|| separator.as_bytes().last().copied())
                        .or(last_byte);
                }
                success_count += 1;

                if process_result.guardrail_triggered {
                    guardrail_count += 1;
                }

                if process_result.view_differs {
                    view_differs_count += 1;
                }

                if let (Some(orig), Some(trans)) = (
                    process_result.original_tokens,
                    process_result.transformed_tokens,
                ) {
                    measured_files += 1;
                    total_original_tokens += orig;
                    total_transformed_tokens += trans;
                }
            }
            Err(e) => {
                report_file_error(display_path(path), e);
                error_count += 1;
            }
        }
    }

    writer.flush()?;

    let processed_successes = run.as_ref().map_or(success_count, |r| r.total);
    if processed_successes == 0 {
        anyhow::bail!("All {} file(s) failed to process", error_count);
    }

    if error_count > 0 {
        let _ = writeln!(
            io::stderr().lock(),
            "\nProcessed {} file(s) successfully, {} failed",
            processed_successes,
            error_count
        );
    }

    if guardrail_count > 0 {
        let total = success_count + error_count;
        crate::debug_log!(
            "[skim:guardrail] triggered on {}/{} files",
            guardrail_count,
            total
        );
    }

    // Headers can exceed the character limit even if all shown bodies have zero tokens.
    let measured_char_run = matches!(budget, Some(RunBudget::Chars(_)))
        && run.as_ref().is_some_and(|r| r.selection.changed())
        && measured_files == success_count;
    debug_assert_eq!(view_differs_count, view_differs_total);

    if options.process.show_stats && (total_original_tokens > 0 || measured_char_run) {
        let suffix = format!(" across {} file(s)", success_count);
        report_token_stats(
            Some(total_original_tokens),
            Some(total_transformed_tokens),
            &suffix,
        );
    }

    // Record per-file analytics rows (Phase A2 — fixes PF-001 for multi/glob/dir).
    //
    // Capture project_path and common fields on the MAIN thread before any
    // background spawn. Consume `results` by value so output Strings MOVE into
    // the rows without cloning.
    //
    // Behaviour change (intentional): N per-file rows are emitted for BOTH plain
    // and --show-stats, replacing the single aggregate row.  Err entries (files
    // that failed to process) are skipped — they already produced stderr output.
    if options.analytics_enabled {
        let cwd = std::env::current_dir()
            .unwrap_or_default()
            .display()
            .to_string();

        // EVERY ROW OF A BATCH IS UNMEASURED, and that is the honest answer
        // rather than a missing one.
        //
        // `aggregate_notice` above is ONE line of stderr for the whole RUN.
        // `notice_tokens` and `notice_bytes` are PER-FILE columns and
        // `token_savings` has no invocation dimension to hang a run-scoped
        // measurement on, so there is no per-file number here that was ever
        // emitted. Every encoding that produces one is a fabrication:
        //
        // - charge every differing row: the run is billed N times for one
        //   emission;
        // - split it N ways: per-file costs nobody emitted, which do not even
        //   sum back cleanly under integer division;
        // - charge the FIRST differing row via `Option::take` — what this did.
        //   The run TOTAL was right, and the per-file attribution was not: after
        //   a 40-file run one arbitrary file carried the entire disclosure cost
        //   and 39 carried a measured ZERO, with nothing in any row marking the
        //   regime (architecture-04).
        //
        // So the rows record `notice_measured: false`, which
        // `analytics::file_op_notice_cost` maps to SQL NULL in BOTH columns —
        // "not measured in this regime". BOTH matters:
        // `AnalyticsDb::DELIVERED_ROW` selects on `notice_tokens IS NOT NULL`
        // and `delivered_unmeasured_rows` counts `notice_bytes IS NOT NULL AND
        // notice_tokens IS NULL`, so NULLing only the tokens would move the
        // whole batch into a counter that exists to expose untokenisable
        // DISCLOSURES. Two NULLs leave the batch out of both, which is where a
        // run-scoped measurement belongs until the schema can carry one.
        //
        // What this gives up, stated plainly: the batch's real disclosure cost
        // is now recorded NOWHERE, where before it was recorded once and
        // mis-attributed. It is not silently zeroed — `notice: None` on every
        // row would have done that, and a measured zero DELETES the cost from
        // the delivered series and biases the headline UP (PF-036's favourable
        // direction), which is worse than the mis-attribution it would fix. The
        // rows still feed the continuity series through `raw_tokens` /
        // `compressed_tokens`, and still record `served`.
        let window = crate::process::raw_window(process_options.mode, process_options.trunc);
        let rows: Vec<crate::analytics::FileOpRow> = results
            .into_iter()
            .filter_map(|(path, result)| {
                let pr = result.ok()?;
                let served = pr.served;
                let counts = crate::analytics::FileCounts::for_read(
                    (pr.original_tokens, pr.transformed_tokens),
                    window,
                    pr.output,
                    || Some(crate::analytics::RawSource::Reread(path.clone())),
                )?;
                Some(crate::analytics::FileOpRow {
                    counts,
                    original_cmd: format!("skim {}", path.display()),
                    language: pr.language.map(|l| l.as_str().to_string()),
                    parse_tier: pr.parse_tier.map(str::to_string),
                    // No per-file disclosure exists to carry, and the row says
                    // so rather than claiming a zero — see the block above.
                    notice: None,
                    notice_measured: false,
                    served,
                })
            })
            .collect();

        let common = crate::analytics::FileOpCommon {
            mode: Some(process_options.mode.name().to_owned()),
            project_path: cwd,
            session_id: options.session_id.clone(),
        };

        crate::analytics::record_file_ops(options.analytics_enabled, rows, common);
    }

    Ok(())
}

/// Process a list of explicitly specified file arguments.
///
/// Each argument may be:
/// - An existing directory path — collect files with [`collect_files_from_directory`]
/// - An existing file path — add the path directly
/// - A glob pattern (contains `*`, `?`, `[`, or `{` and names no existing path)
///   — expand it with the same rules as [`process_glob`]
///
/// Existing literal paths follow the plain-path rules, even with glob characters.
///
/// All resolved paths are collected into a single `Vec<PathBuf>` and processed
/// together. This enables `skim file1.ts file2.ts` and mixed forms like
/// `skim 'src/**/*.ts' extra.py`.
pub(crate) fn process_explicit_files(
    args: &[String],
    options: MultiFileOptions,
) -> anyhow::Result<()> {
    let paths = resolve_explicit_paths(args, options.no_ignore)?;
    process_files(paths, args, options)
}

#[allow(clippy::disallowed_methods)] // Report file errors even if stderr cannot accept a line
fn report_file_error(path: impl std::fmt::Display, error: impl std::fmt::Display) {
    let _ = writeln!(io::stderr().lock(), "Error processing {path}: {error}");
}

/// Resolve the explicit list with the same command-line order and ignore rules as the transform.
pub(crate) fn passthrough_explicit_files(args: &[String], no_ignore: bool) -> anyhow::Result<()> {
    passthrough_paths(&resolve_explicit_paths(args, no_ignore)?)
}

/// Stream resolved paths as raw bytes in the given order.
/// Report each input error and continue, even if part of that file reached stdout.
/// An empty set succeeds. A non-empty set needs at least one complete file.
/// Keep the write error so the CLI can return 141 for a closed pipe.
#[allow(clippy::disallowed_methods)] // Multi-file output needs one stdout lock for the raw byte stream
pub(crate) fn passthrough_paths(paths: &[PathBuf]) -> anyhow::Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let stdout = io::stdout();
    let mut out = stdout.lock();
    let mut successes = 0;
    for path in paths {
        match copy_file_raw(path, &mut out) {
            Ok(()) => successes += 1,
            Err(FileCopyError::Input(error)) => report_file_error(display_path(path), error),
            Err(FileCopyError::Output(error)) => Err(error)?,
        }
    }
    out.flush()?;
    if successes == 0 {
        anyhow::bail!("All {} file(s) failed to process", paths.len());
    }
    Ok(())
}

/// Resolve a mixed explicit list once for both transformed and raw output.
/// Keep partial-failure warnings, the all-fail error and command-line order.
/// Each glob or folder is sorted by path inside its own argument (the walker
/// sort in `configure_walker`).
fn resolve_explicit_paths(args: &[String], no_ignore: bool) -> anyhow::Result<Vec<PathBuf>> {
    debug_assert!(
        !args.is_empty(),
        "BUG: resolve_explicit_paths called with empty args"
    );
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut errors: Vec<String> = Vec::new();

    for arg in args {
        if is_glob_arg(arg) {
            // Glob expansion — validate then walk
            match expand_glob_to_paths(arg, no_ignore) {
                Ok(mut matched) => paths.append(&mut matched),
                Err(e) => errors.push(format!("{arg}: {e}")),
            }
        } else {
            let path = PathBuf::from(arg);
            if path.is_dir() {
                let mut dir_files = collect_files_from_directory(&path, no_ignore);
                if dir_files.is_empty() {
                    errors.push(format!(
                        "No files found in directory '{}'{}",
                        path.display(),
                        probe_no_ignore_hint(&path, no_ignore, directory_entry_matches)
                    ));
                } else {
                    paths.append(&mut dir_files);
                }
            } else if path.exists() {
                paths.push(path);
            } else {
                errors.push(format!("File not found: '{}'", path.display()));
            }
        }
    }

    if !errors.is_empty() && paths.is_empty() {
        // All arguments failed — report the first error as the primary message,
        // then list the rest.
        let mut msg = errors.remove(0);
        for e in errors {
            msg.push('\n');
            msg.push_str(&e);
        }
        anyhow::bail!("{}", msg);
    }

    // Partial failures: warn on stderr but continue with resolved paths.
    for e in &errors {
        let _ = crate::cmd::execution::write_line_to_stderr(&format!("Warning: {e}"));
    }

    if paths.is_empty() {
        anyhow::bail!(
            "No files found for the given arguments{}",
            no_ignore_hint(!no_ignore)
        );
    }

    // Rewritten cat/head/tail keep repeats, as the original commands do.
    // Direct skim lists keep the first occurrence of each resolved path.
    // The comparison is lexical, so `a.ts` and `./a.ts` stay two entries.
    if crate::output::rewrite_origin().is_none() {
        let mut seen: HashSet<PathBuf> = HashSet::with_capacity(paths.len());
        paths.retain(|path| seen.insert(path.clone()));
    }

    Ok(paths)
}

/// Expand a glob pattern to a list of matching paths.
///
/// Separated from [`process_glob`] so it can be used within
/// [`process_explicit_files`] without going through the full single-glob
/// pipeline (which calls `process_files` directly).
fn expand_glob_to_paths(pattern: &str, no_ignore: bool) -> anyhow::Result<Vec<PathBuf>> {
    validate_glob_pattern(pattern)?;

    let (walk_root, glob_pattern) = glob_walk_root(pattern);

    let glob = GlobBuilder::new(glob_pattern)
        .literal_separator(false)
        .build()
        .map_err(|e| anyhow::anyhow!("Invalid glob pattern '{}': {}", pattern, e))?;
    let matcher = glob.compile_matcher();
    let matches_file = |entry: &DirEntry| {
        entry.file_type().is_some_and(|ft| ft.is_file())
            && entry
                .path()
                .strip_prefix(walk_root)
                .ok()
                .is_some_and(|rel| matcher.is_match(rel))
    };

    let mut builder = WalkBuilder::new(walk_root);
    configure_walker(&mut builder, no_ignore);

    let paths: Vec<PathBuf> = builder
        .build()
        .filter_map(Result::ok)
        .filter(&matches_file)
        .map(DirEntry::into_path)
        .collect();

    if paths.is_empty() {
        anyhow::bail!(
            "No files found: pattern '{}'{}",
            pattern,
            probe_no_ignore_hint(Path::new(walk_root), no_ignore, matches_file)
        );
    }

    Ok(paths)
}

/// Process multiple files matched by glob pattern.
///
/// Uses `ignore::WalkBuilder` for directory walking (respects `.gitignore`
/// and hidden file rules by default), then filters entries with a
/// `globset::GlobMatcher` to match the user's glob pattern. This ensures
/// gitignore rules are applied *before* glob matching, so gitignored files
/// are excluded even when the glob would otherwise match them.
pub(crate) fn process_glob(pattern: &str, options: MultiFileOptions) -> anyhow::Result<()> {
    let paths = expand_glob_to_paths(pattern, options.no_ignore)?;
    process_files(paths, &[], options)
}

fn directory_entry_matches(entry: &DirEntry) -> bool {
    entry.file_type().is_some_and(|ft| ft.is_file()) && Language::from_path(entry.path()).is_some()
}

/// Collect all supported files from a directory recursively.
///
/// Uses `ignore::WalkBuilder` to walk the directory tree, respecting
/// `.gitignore` and hidden file rules. Filters for supported extensions
/// using `Language::from_path()`.
///
/// Walk errors (e.g. permission-denied on individual entries) are
/// intentionally dropped via `filter_map(|e| e.ok())`. A single
/// unreadable file should not abort traversal of an entire directory
/// tree -- this matches ripgrep/fd behavior.
fn collect_files_from_directory(dir: &Path, no_ignore: bool) -> Vec<PathBuf> {
    let mut builder = WalkBuilder::new(dir);
    configure_walker(&mut builder, no_ignore);

    builder
        .build()
        .filter_map(Result::ok)
        .filter(directory_entry_matches)
        .map(DirEntry::into_path)
        .collect()
}

/// Process all supported files in a directory recursively
pub(crate) fn process_directory(dir: &Path, options: MultiFileOptions) -> anyhow::Result<()> {
    let paths = collect_files_from_directory(dir, options.no_ignore);

    if paths.is_empty() {
        anyhow::bail!(
            "No files found: directory '{}'{}",
            dir.display(),
            probe_no_ignore_hint(dir, options.no_ignore, directory_entry_matches)
        );
    }

    process_files(paths, &[], options)
}

/// Collect skim-supported file paths from a directory for passthrough mode.
///
/// Mirrors `collect_files_from_directory` but is `pub(crate)` so the passthrough
/// gate in `process_single_arg` can enumerate files without running the transform
/// pipeline.  Returns an empty `Vec` when the directory is empty or has no
/// skim-supported files.
pub(crate) fn collect_passthrough_paths_dir(dir: &Path, no_ignore: bool) -> Vec<PathBuf> {
    collect_files_from_directory(dir, no_ignore)
}

/// Expand a glob pattern to matching file paths for passthrough mode.
///
/// Mirrors `expand_glob_to_paths` but is `pub(crate)` so the passthrough gate
/// in `process_single_arg` can enumerate files without running the transform
/// pipeline.
pub(crate) fn collect_passthrough_paths_glob(
    pattern: &str,
    no_ignore: bool,
) -> anyhow::Result<Vec<PathBuf>> {
    expand_glob_to_paths(pattern, no_ignore)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_options() -> ProcessOptions {
        ProcessOptions {
            mode: Mode::Structure,
            explicit_lang: None,
            use_cache: false,
            show_stats: true,
            trunc: crate::cascade::TruncationOptions {
                token_budget: Some(100),
                ..Default::default()
            },
            line_numbers: false,
            batch: true,
        }
    }

    fn result(text: &str) -> ProcessResult {
        ProcessResult {
            output: text.to_string(),
            original_tokens: Some(1000),
            transformed_tokens: Some(999),
            guardrail_triggered: false,
            served: None,
            parse_tier: Some("full"),
            language: Some(Language::Rust),
            stdin_raw: None,
            view_differs: true,
            bound: None,
            token_mode: None,
        }
    }

    fn run_file<'a>(path: &'a str, pr: &'a ProcessResult) -> RunFile<'a> {
        RunFile {
            path: Path::new(path),
            prefix: String::new(),
            pass_1: pr,
        }
    }

    #[test]
    fn run_fits_uses_the_strict_character_limit_with_the_notice() {
        let notice = emitted_notice_cost(None, "structure", 1, 1, false).unwrap();
        let last_fit = MAX_STDOUT_CHARS - notice.line().chars().count() - 1;
        assert!(run_fits(&"é".repeat(last_fit), Some(&notice)));
        assert!(!run_fits(&"é".repeat(last_fit + 1), Some(&notice)));
    }

    #[test]
    fn char_limits_charge_the_exact_aggregate_notice_to_pass_one() {
        let pr = result("view\n");
        let files = [run_file("a.rs", &pr)];
        // The second path failed. The aggregate still uses both paths. With
        // headers, the charge is the header notice, also with no changed body.
        for (differing, show_headers) in [(1, false), (0, true)] {
            let origin = NoticeOrigin::new(Some("cat"), show_headers);
            let limits = char_limits(
                origin,
                Mode::Structure,
                differing,
                2,
                &files,
                MAX_STDOUT_CHARS,
            );
            let notice =
                emitted_notice_cost(Some("cat"), "structure", differing, 2, show_headers).unwrap();
            assert_eq!(
                limits.fit + notice.line().chars().count(),
                MAX_STDOUT_CHARS - 1
            );
            assert!(limits.cut <= limits.rung && limits.rung <= limits.fit);
        }
    }

    #[test]
    fn only_the_cut_reserve_charges_the_two_longest_display_paths() {
        let pr = result("view\n");
        let long = "component/".repeat(90) + "a.rs";
        let longer = "component/".repeat(100) + "b.rs";
        let short = [
            run_file("a.rs", &pr),
            run_file("b.rs", &pr),
            run_file("c.rs", &pr),
        ];
        let deep = [
            run_file(&long, &pr),
            run_file("c.rs", &pr),
            run_file(&longer, &pr),
        ];
        let limits = |files: &[RunFile<'_>]| {
            char_limits(
                NoticeOrigin::new(None, true),
                Mode::Structure,
                3,
                3,
                files,
                MAX_STDOUT_CHARS,
            )
        };
        let short_limits = limits(&short);
        let deep_limits = limits(&deep);
        assert_eq!(deep_limits.rung, short_limits.rung);
        assert_eq!(
            short_limits.cut - deep_limits.cut,
            long.len() + longer.len() - 8
        );
    }

    #[test]
    fn printed_notice_chooses_the_run_notice_instead_of_the_aggregate() {
        let facts = RunNoticeFacts {
            budget: RunBudget::Chars(MAX_STDOUT_CHARS),
            requested: Mode::Structure,
            served: Mode::Signatures,
            differing: 1,
            total: 1,
            cut: 0,
            omitted: 0,
            kept_pass_1: 0,
            last_shown: None,
            first_omitted: None,
        };
        let origin = NoticeOrigin::new(Some("cat"), false);
        let aggregate = printed_notice(None, origin, Mode::Structure, &[], 1, 2).unwrap();
        assert_eq!(
            aggregate.line(),
            emitted_notice_cost(Some("cat"), "structure", 1, 2, false)
                .unwrap()
                .line()
        );
        let changed = printed_notice(Some(facts), origin, Mode::Structure, &[], 1, 2).unwrap();
        assert_eq!(changed.line(), run_view_marker(&facts).line());
    }

    /// A hook rewrite of `cat a b` adds a header that `cat` does not print, so
    /// the aggregate notice prints with raw bodies. Its count stays the number
    /// of changed bodies. A direct `skim a b` adds no notice for its headers.
    #[test]
    fn hook_headers_print_the_notice_with_the_exact_body_count() {
        let hook = NoticeOrigin::new(Some("cat"), true);
        for differing in [0, 1] {
            let notice = printed_notice(None, hook, Mode::Pseudo, &[], differing, 2)
                .expect("the headers differ from cat");
            assert!(
                notice
                    .line()
                    .contains("each file starts with a // <path> header; ")
                    && notice.line().contains(&format!(": {differing}/2 files ")),
                "{}",
                notice.line()
            );
        }
        let no_header = NoticeOrigin::new(Some("cat"), false);
        assert!(printed_notice(None, no_header, Mode::Pseudo, &[], 0, 2).is_none());
        let direct = NoticeOrigin::new(None, true);
        assert!(printed_notice(None, direct, Mode::Pseudo, &[], 0, 2).is_none());
        let changed = printed_notice(None, direct, Mode::Pseudo, &[], 1, 2).unwrap();
        assert!(!changed.line().contains("<path>"), "{}", changed.line());
    }

    #[test]
    fn seal_run_uses_the_trailer_and_drops_a_path_only_if_needed() {
        let pr = result("view\n");
        for (parts, show_path) in [(500, true), (3000, false)] {
            let path = "component/".repeat(parts) + "a.rs";
            let files = [run_file(&path, &pr), run_file("b.rs", &pr)];
            let selected = pass_one_set(&files, RunBudget::Chars(MAX_STDOUT_CHARS), &|s| {
                Some(s.chars().count())
            })
            .accept(
                "x".repeat(MAX_STDOUT_CHARS),
                Mode::Signatures,
                Mode::Structure,
            );
            let report = seal_run(
                selected,
                &files,
                RunBudget::Chars(MAX_STDOUT_CHARS),
                NoticeOrigin::new(None, true),
                2,
            );
            let notice = report.notice.unwrap();
            assert_eq!(report.selection.output, run_trailer_line(0, 2).unwrap());
            assert!(report.selection.bodies.is_empty());
            assert!(run_fits(&report.selection.output, Some(&notice)));
            assert!(notice.line().contains("[skim] structure view"));
            assert!(notice.line().contains("0/2 files"));
            assert_eq!(notice.line().contains("first omitted"), show_path);
        }
    }

    #[test]
    fn piece_prefix_matches_stream_bytes_after_a_failed_first_file() {
        let mut stream = Vec::new();
        for (idx, path, body) in [(1, "b.rs", "body"), (2, "c.rs", "next\n")] {
            write!(
                stream,
                "{}{}",
                piece_prefix(idx, Path::new(path), true),
                body
            )
            .unwrap();
        }
        assert_eq!(stream, b"\n// b.rs\nbody\n// c.rs\nnext\n");
        assert_eq!(piece_prefix(0, Path::new("a.rs"), true), "// a.rs\n");
        assert_eq!(piece_prefix(9, Path::new("a.rs"), false), "");
    }

    #[test]
    fn rung_options_keep_annotations_and_use_one_serde_structure_entry() {
        let pr = result("pass 1\n");
        let files = [run_file("a.json", &pr)];
        let mut opts = run_options();
        opts.line_numbers = true;
        let set = run_rung(
            &files,
            Mode::Types,
            RungKind::Probe,
            RunStage::new(RunBudget::Tokens(100), Limits::uniform),
            opts,
            &|_, got| {
                assert_eq!(got.mode, Mode::Structure);
                assert!(got.line_numbers && got.batch);
                assert!(!got.show_stats);
                assert_eq!(got.trunc.token_budget, None);
                Ok(result("rung\n"))
            },
            &|s| Some(s.len()),
        );
        assert_eq!(set.pieces.len(), 1);
        assert_eq!(
            crate::run_budget::set_fits(&set.pieces, RunBudget::Tokens(100), 100, &|s| Some(
                s.len()
            ))
            .unwrap(),
            "rung\n"
        );
    }

    #[test]
    fn an_all_empty_rung_leaves_the_last_nonempty_cut_base() {
        let pr = result("structure\n".repeat(30).as_str());
        let files = [run_file("a.rs", &pr)];
        let budget = RunBudget::Tokens(100);
        let selected = select_run(
            &files,
            RunStage::new(budget, Limits::uniform),
            run_options(),
            &|_, opts| {
                Ok(result(&if opts.mode == Mode::Types {
                    " \n".to_string()
                } else {
                    "signature\n".repeat(20)
                }))
            },
            &|s| Some(s.len()),
        )
        .unwrap();
        assert_eq!(selected.mode, Mode::Signatures);
        assert!(selected.bodies[0].cut);
        assert!(selected.output.contains("truncated"));
        assert!(!selected.output.contains("structure"));
    }

    #[test]
    fn a_partly_empty_rung_keeps_pass_one_and_can_fit() {
        let function = result("function structure\n");
        let constant = result("const C: u8 = 1;\n");
        let files = [run_file("a.rs", &function), run_file("b.rs", &constant)];
        let budget = RunBudget::Tokens(30);
        let selected = select_run(
            &files,
            RunStage::new(budget, Limits::uniform),
            run_options(),
            &|path, opts| {
                Ok(result(
                    if opts.mode == Mode::Types || path == Path::new("b.rs") {
                        "\n"
                    } else {
                        "fn f();\n"
                    },
                ))
            },
            &|s| Some(s.len()),
        )
        .unwrap();
        assert_eq!(selected.mode, Mode::Signatures);
        assert_eq!(selected.output, "fn f();\nconst C: u8 = 1;\n");
        assert_eq!(selected.kept_pass_1, [false, true]);
        assert!(!selected.bodies.iter().any(|body| body.cut));
    }

    #[test]
    fn a_token_rung_takes_pass_one_only_if_every_view_fails() {
        let pr = result("pass 1\n");
        let files = [run_file("a.rs", &pr), run_file("script", &pr)];
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let set = run_rung(
            &files,
            Mode::Types,
            RungKind::CutBase,
            RunStage::new(RunBudget::Tokens(100), Limits::uniform),
            run_options(),
            &|_, _| {
                calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                anyhow::bail!("rung error")
            },
            &|s| Some(s.len()),
        );
        // `a.rs` tries its rung and the requested view, `script` only the latter.
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 3);
        assert!(
            set.pieces
                .iter()
                .all(|p| matches!(&p.body, Body::Whole(s) if s == "pass 1\n"))
        );
        assert_eq!(set.kept_pass_1, [true, true]);
        assert!(!set.is_empty);
    }

    #[test]
    fn char_planner_shares_raw_bodies_with_pass_one() {
        let pr = result(&"résumé\n".repeat(100));
        let files = [RunFile {
            prefix: "// résumé.unknown\n".into(),
            ..run_file("raw.unknown", &pr)
        }];
        let budget = RunBudget::Chars(100);
        let count = |_: &str| panic!("raw character pieces do not need a joined count");
        let pass_one = pass_one_set(&files, budget, &count);
        let cut_base = run_rung(
            &files,
            Mode::Types,
            RungKind::CutBase,
            RunStage::new(budget, Limits::uniform),
            run_options(),
            &|_, _| panic!("raw files do not transform"),
            &count,
        );

        for piece in [&pass_one.pieces[0], &cut_base.pieces[0]] {
            let text = match &piece.body {
                Body::Fixed(text) | Body::Whole(text) => text.as_ref(),
                body => panic!("expected an uncut raw body, got {body:?}"),
            };
            assert!(std::ptr::eq(text, pr.output.as_str()));
            assert_eq!(piece.count, (piece.prefix.clone() + text).chars().count());
        }
    }

    #[test]
    fn char_rung_keeps_empty_and_unknown_pass_one_bodies_cuttable() {
        let pr = result("pass 1\n");
        let files = [run_file("a.rs", &pr), run_file("script", &pr)];
        let rung = run_rung(
            &files,
            Mode::Types,
            RungKind::Probe,
            RunStage::new(RunBudget::Chars(100), Limits::uniform),
            run_options(),
            &|_, _| Ok(result("\n")),
            &|s| Some(s.chars().count()),
        );
        assert!(rung.pieces.iter().all(|p| matches!(p.body, Body::Whole(_))));
        assert_eq!(rung.pieces[0].cut_language, Some(Language::Rust));
        assert_eq!(rung.pieces[1].cut_language, None);
    }

    #[test]
    fn char_run_cuts_a_retained_structure_body_in_a_types_run() {
        let structure = result(&"const A: u8 = 1;\n".repeat(100));
        let typed = result(&"struct B;\n".repeat(100));
        let files = [run_file("a.rs", &structure), run_file("b.rs", &typed)];
        let count = |s: &str| Some(s.chars().count());
        let budget = RunBudget::Chars(200);
        let selected = select_run(
            &files,
            RunStage::new(budget, Limits::uniform),
            run_options(),
            &|path, opts| {
                Ok(if path == Path::new("a.rs") {
                    result("\n")
                } else if opts.mode == Mode::Types {
                    result("struct B;\n")
                } else {
                    result(&"struct B;\n".repeat(100))
                })
            },
            &count,
        )
        .unwrap();
        assert_eq!(selected.mode, Mode::Types);
        assert_eq!(selected.omitted, 0);
        assert_eq!(
            selected.bodies[1].replacement.as_deref().unwrap(),
            "struct B;\n"
        );
        assert!(selected.bodies[0].cut && selected.output.starts_with("const A: u8 = 1;\n"));
        assert!(selected.output.chars().count() <= 200);
    }

    #[test]
    fn char_run_accepts_a_rung_above_the_cut_limit() {
        let pr = result(&"structure\n".repeat(100));
        let files = [run_file("a.rs", &pr)];
        let signatures = "// résumé\n".repeat(10);
        let count = |s: &str| Some(s.chars().count());
        let budget = RunBudget::Chars(150);
        let selected = select_run(
            &files,
            RunStage::new(budget, |limit| Limits {
                fit: limit,
                rung: signatures.chars().count(),
                cut: 80,
            }),
            run_options(),
            &|_, _| Ok(result(&signatures)),
            &count,
        )
        .unwrap();
        assert_eq!(selected.mode, Mode::Signatures);
        assert_eq!(selected.output, signatures);
    }

    #[test]
    fn a_line_bound_marker_counts_the_lines_outside_the_bound() {
        let pr = result("pass 1\n");
        let files = [run_file("a.rs", &pr)];
        for last in [false, true] {
            let mut opts = run_options();
            if last {
                opts.trunc.last_lines = Some(3);
            } else {
                opts.trunc.max_lines = Some(3);
            }
            let set = run_rung(
                &files,
                Mode::Types,
                RungKind::CutBase,
                RunStage::new(RunBudget::Tokens(10), Limits::uniform),
                opts,
                &|_, opts| {
                    let bounded = opts.trunc.max_lines.or(opts.trunc.last_lines).is_some();
                    Ok(result(&"view line\n".repeat(if bounded { 3 } else { 9 })))
                },
                &|s| Some(s.len()),
            );
            let Body::PreCut { kept, marker, .. } = &set.pieces[0].body else {
                panic!("expected a cut body, got {:?}", set.pieces[0].body);
            };
            assert_eq!(kept, "");
            assert!(marker.contains("(9 lines truncated)"), "{marker}");
        }
    }

    #[test]
    fn a_token_cut_base_keeps_only_a_small_part_of_a_large_file() {
        let pr = result("pass 1\n");
        for (path, bound) in [
            ("a.unknown", None),
            ("a.unknown", Some(false)),
            ("a.unknown", Some(true)),
            ("a.rs", None),
            ("a.rs", Some(false)),
            ("a.rs", Some(true)),
        ] {
            let files = [run_file(path, &pr)];
            let mut opts = run_options();
            match bound {
                Some(true) => opts.trunc.last_lines = Some(5),
                Some(false) => opts.trunc.max_lines = Some(5),
                None => {}
            }
            let set = run_rung(
                &files,
                opts.mode,
                RungKind::CutBase,
                RunStage::new(RunBudget::Tokens(200), Limits::uniform),
                opts,
                &|_, _| Ok(result(&"a line of the view\n".repeat(20_000))),
                &|s| Some(s.len()),
            );
            let piece = &set.pieces[0];
            let Body::PreCut { kept, marker, .. } = &piece.body else {
                panic!("{path} {bound:?}: {:?}", piece.body);
            };
            assert!(kept.contains("a line of the view"), "{path} {bound:?}");
            let tail = piece.tail.as_ref().map_or(0, |tail| tail.text.capacity());
            let head = piece.head.as_ref().map_or(0, |head| head.text.capacity());
            let held = kept.capacity() + marker.capacity() + tail + head;
            assert!(held <= 1_000, "{path} {bound:?}: {held} bytes");
        }
    }

    #[test]
    fn probe_stop_still_transforms_every_file_and_cannot_accept_a_failed_set() {
        let pr = result("pass 1\n");
        let files: Vec<_> = (0..8).map(|_| run_file("a.rs", &pr)).collect();
        for jobs in [1, 4] {
            let calls = std::sync::atomic::AtomicUsize::new(0);
            let set = rayon::ThreadPoolBuilder::new()
                .num_threads(jobs)
                .build()
                .unwrap()
                .install(|| {
                    run_rung(
                        &files,
                        Mode::Types,
                        RungKind::Probe,
                        RunStage::new(RunBudget::Tokens(100), Limits::uniform),
                        run_options(),
                        &|_, _| {
                            calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            Ok(result(&"a".repeat(70)))
                        },
                        &|s| Some(s.len()),
                    )
                });
            assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 8);
            assert!(!set.complete);
            assert!(!set.is_empty);
            assert!(
                set.fitting(RunBudget::Tokens(100), 100, &|s| Some(s.len()))
                    .is_none()
            );
        }
    }

    #[test]
    fn probe_sum_caps_each_addition_and_never_wraps_large_counts() {
        let sum = std::sync::atomic::AtomicUsize::new(0);
        let stop = std::sync::atomic::AtomicBool::new(false);
        note_probe_count(usize::MAX, 100, &sum, &stop);
        assert_eq!(sum.load(std::sync::atomic::Ordering::Relaxed), 101);
        assert!(stop.load(std::sync::atomic::Ordering::Relaxed));
    }

    #[test]
    fn cut_base_precuts_count_view_lines_and_keep_one_marker() {
        let pr = result("pass 1\n");
        let files = [run_file("a.rs", &pr)];
        let set = run_rung(
            &files,
            Mode::Types,
            RungKind::CutBase,
            RunStage::new(RunBudget::Tokens(100), Limits::uniform),
            run_options(),
            &|_, _| Ok(result(&"type A = u64;\n".repeat(100))),
            &|s| Some(s.len()),
        );
        let Body::PreCut {
            kept,
            marker,
            total_view_lines,
            marked_count,
        } = &set.pieces[0].body
        else {
            panic!("expected worker pre-cut")
        };
        assert_eq!(*total_view_lines, 100);
        assert_eq!(marker.lines().count(), 1);
        assert!(marker.contains(&format!("{} lines", 100 - kept.lines().count())));
        assert_eq!(*marked_count, kept.len() + marker.len());
        assert!(*marked_count <= 100);
    }

    #[test]
    fn failed_counts_never_accept_content() {
        let pr = result("pass 1\n");
        let files = [run_file("a.rs", &pr)];
        let budget = RunBudget::Tokens(1);
        let selected = select_run(
            &files,
            RunStage::new(budget, Limits::uniform),
            run_options(),
            &|_, _| Ok(result("rung\n")),
            &|_| None,
        )
        .unwrap();
        assert!(selected.bodies.is_empty());
        assert_eq!(selected.omitted, 1);
        assert!(selected.output.contains("SKIM_PASSTHROUGH=1"));
    }

    #[test]
    fn fitting_pass_one_keeps_all_bytes_and_does_not_transform() {
        let pr = result("pass 1\n");
        let files = [run_file("a.rs", &pr)];
        let budget = RunBudget::Tokens(100);
        let selected = select_run(
            &files,
            RunStage::new(budget, Limits::uniform),
            run_options(),
            &|_, _| panic!("fitting pass one must not transform"),
            &|s| Some(s.len()),
        )
        .unwrap();
        assert_eq!(selected.output, "pass 1\n");
        assert_eq!(selected.mode, Mode::Structure);
        assert_eq!(selected.omitted, 0);
        assert!(!selected.changed());
    }

    #[test]
    fn final_results_use_shown_bodies_for_stats_and_keep_errors() {
        let paths = [
            PathBuf::from("a.rs"),
            PathBuf::from("b.rs"),
            PathBuf::from("c.rs"),
        ];
        let input = vec![
            (&paths[0], Ok(result("stale"))),
            (&paths[1], Err(anyhow::anyhow!("invalid UTF-8"))),
            (&paths[2], Ok(result("omitted"))),
        ];
        let mut selected = RunSelection {
            output: "cut\n".to_string(),
            bodies: vec![PlannedBody {
                replacement: Some("cut\n".to_string()),
                cut: true,
            }],
            mode: Mode::Types,
            requested: Mode::Structure,
            differing: vec![false, false],
            kept_pass_1: vec![false, false],
            omitted: 1,
        };
        let shown = final_results(input, &mut selected, run_options(), &|s| Some(s.len()));
        assert_eq!(shown.len(), 2);
        let pr = shown[0].1.as_ref().unwrap();
        assert_eq!(pr.output, "cut\n");
        assert_eq!(pr.original_tokens, Some(1000));
        assert_eq!(pr.transformed_tokens, Some(4));
        assert!(pr.view_differs);
        assert_eq!(
            shown[1].1.as_ref().unwrap_err().to_string(),
            "invalid UTF-8"
        );
    }

    #[test]
    fn changed_bodies_clear_cached_analytics_counts_without_stats() {
        let path = PathBuf::from("a.rs");
        let mut selected = RunSelection {
            output: "new".to_string(),
            bodies: vec![PlannedBody {
                replacement: Some("new".to_string()),
                cut: false,
            }],
            mode: Mode::Signatures,
            requested: Mode::Structure,
            differing: vec![true],
            kept_pass_1: vec![false],
            omitted: 0,
        };
        let mut opts = run_options();
        opts.show_stats = false;
        let shown = final_results(
            vec![(&path, Ok(result("cached")))],
            &mut selected,
            opts,
            &|_| panic!("analytics counts stay off the main thread"),
        );
        assert_eq!(shown[0].1.as_ref().unwrap().transformed_tokens, None);
        assert_eq!(shown[0].1.as_ref().unwrap().output, "new");
    }

    #[test]
    fn test_has_glob_pattern() {
        assert!(has_glob_pattern("*.ts"));
        assert!(has_glob_pattern("src/**/*.js"));
        assert!(has_glob_pattern("file?.py"));
        assert!(has_glob_pattern("file[123].rs"));
        assert!(has_glob_pattern("*.{js,ts}"));
        assert!(has_glob_pattern("src/{a,b}.ts"));
        assert!(!has_glob_pattern("file.ts"));
        assert!(!has_glob_pattern("src/main.rs"));
    }

    #[test]
    fn test_validate_glob_pattern_accepts_absolute_unix_paths() {
        // Absolute paths are legitimate in AI agent workflows where the full
        // path is known. They must NOT be rejected.
        assert!(validate_glob_pattern("/etc/passwd").is_ok());
        assert!(validate_glob_pattern("/Users/foo/src/**/*.ts").is_ok());
        assert!(validate_glob_pattern("/src/**/*.ts").is_ok());
    }

    #[test]
    fn test_validate_glob_pattern_accepts_windows_drive_paths() {
        // Windows drive-letter paths are absolute local paths, not network
        // paths. Allow them so Windows users can pass absolute paths.
        assert!(validate_glob_pattern("C:\\Users\\*.ts").is_ok());
        assert!(validate_glob_pattern("D:/projects/**/*.rs").is_ok());
    }

    #[test]
    fn test_validate_glob_pattern_rejects_parent_traversal() {
        let result = validate_glob_pattern("../secret/*.ts");
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("parent directory traversal"), "got: {msg}");
    }

    #[test]
    fn test_validate_glob_pattern_rejects_embedded_parent_traversal() {
        let result = validate_glob_pattern("src/../../etc/passwd");
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("parent directory traversal"), "got: {msg}");
    }

    #[test]
    fn test_validate_glob_pattern_rejects_windows_unc_paths() {
        let result = validate_glob_pattern("\\\\server\\share\\*.ts");
        assert!(result.is_err());
        let msg = result.unwrap_err().to_string();
        assert!(msg.contains("UNC network paths"), "got: {msg}");
    }

    #[test]
    fn test_validate_glob_pattern_accepts_valid_relative_patterns() {
        assert!(validate_glob_pattern("src/**/*.ts").is_ok());
        assert!(validate_glob_pattern("*.rs").is_ok());
        assert!(validate_glob_pattern("tests/fixtures/*.py").is_ok());
        assert!(validate_glob_pattern("**/*.{js,ts}").is_ok());
    }

    #[test]
    fn test_validate_glob_pattern_accepts_tilde_prefix() {
        // Tilde is not expanded by the ignore crate (treated as literal),
        // so it is safe to allow as a relative pattern component.
        assert!(validate_glob_pattern("~/*.ts").is_ok());
    }

    // ========================================================================
    // glob_walk_root unit tests
    // ========================================================================

    #[test]
    fn test_glob_walk_root_with_prefix() {
        assert_eq!(glob_walk_root("src/**/*.ts"), ("src", "**/*.ts"));
    }

    #[test]
    fn test_glob_walk_root_no_prefix() {
        assert_eq!(glob_walk_root("*.ts"), (".", "*.ts"));
    }

    #[test]
    fn test_glob_walk_root_multi_segment_prefix() {
        assert_eq!(
            glob_walk_root("src/utils/**/*.ts"),
            ("src/utils", "**/*.ts")
        );
    }

    #[test]
    fn test_glob_walk_root_doublestar_start() {
        assert_eq!(glob_walk_root("**/*.ts"), (".", "**/*.ts"));
    }

    #[test]
    fn test_glob_walk_root_single_dir_star() {
        assert_eq!(glob_walk_root("src/*.rs"), ("src", "*.rs"));
    }

    #[test]
    fn test_glob_walk_root_brace_expansion() {
        assert_eq!(glob_walk_root("src/**/*.{js,ts}"), ("src", "**/*.{js,ts}"));
    }

    #[test]
    fn test_glob_walk_root_question_mark() {
        assert_eq!(glob_walk_root("src/file?.ts"), ("src", "file?.ts"));
    }

    #[test]
    fn test_glob_walk_root_bracket() {
        assert_eq!(glob_walk_root("src/file[123].ts"), ("src", "file[123].ts"));
    }

    #[test]
    fn test_glob_walk_root_no_glob_chars_defensive() {
        // Defensive: if no glob chars exist, treat the entire pattern as root
        // with a match-everything glob. This should not happen in practice
        // (callers check has_glob_pattern first), but must not panic.
        assert_eq!(glob_walk_root("src/file.ts"), ("src/file.ts", "**"));
    }

    // ========================================================================
    // glob_walk_root: absolute path tests
    // ========================================================================

    #[test]
    fn test_glob_walk_root_absolute_path() {
        // /Users/foo/src/**/*.ts should split to root=/Users/foo/src, glob=**/*.ts
        assert_eq!(
            glob_walk_root("/Users/foo/src/**/*.ts"),
            ("/Users/foo/src", "**/*.ts")
        );
    }

    #[test]
    fn test_glob_walk_root_absolute_root_glob() {
        // "/**/*.ts" — glob char immediately after leading slash
        // segments = ["", "**", "*.ts"], static_count = 1 (just "")
        // root_end = 0 + 1 - 1 = 0, but pattern starts with '/', so root = "/"
        assert_eq!(glob_walk_root("/**/*.ts"), ("/", "**/*.ts"));
    }

    #[test]
    fn test_glob_walk_root_absolute_single_dir() {
        // "/src/*.rs" -> ("/src", "*.rs")
        assert_eq!(glob_walk_root("/src/*.rs"), ("/src", "*.rs"));
    }
}
