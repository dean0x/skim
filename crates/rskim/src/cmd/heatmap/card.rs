//! The per-file "before you edit" card of `skim heatmap <file>`.
//!
//! Pure functions, no I/O. [`normalise_target`] maps a file argument to a
//! repo-relative path by text only, [`history_paths`] gives each target in
//! the path form of git's numstat output, and [`build_cards`] builds one card
//! per target from the commits and the metrics of the window. [`sanitize`]
//! runs once on each card string that comes from the repository, so the text
//! and the JSON of a card agree.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::{Serialize, Serializer, ser::SerializeStruct};

use super::excludes::{ExcludeReason, Excludes};
use super::git_source::{HeadTree, OffTreeTarget};
use super::metrics::{is_large_commit, without_quotes};
use super::noise;
use super::types::{CardArg, CommitInfo, Count, CouplingEntry, FileMetrics, HeatmapResult};
use super::view::{ListCaps, Section};
use super::window::format_epoch;

/// Chars of a commit subject, an author name or a partner path on a card.
pub(crate) const CARD_TEXT_MAX_CHARS: usize = 72;

/// The end of a string that [`sanitize`] cut. It counts in the limit.
const CUT_MARK: &str = "...";

/// Chars of a short commit hash.
const SHORT_SHA_CHARS: usize = 7;

/// Distinct authors that a file needs before its card shows owners.
const MIN_OWNERS: usize = 2;

/// A co-change partner on a card.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Partner {
    pub(crate) path: String,
    /// Confidence of the pair, seen from the card's file (`0.0..=1.0`).
    pub(crate) confidence: f64,
    /// Commits that touch both files.
    pub(crate) support: usize,
    /// True for a test file. Test partners come first.
    pub(crate) test: bool,
}

/// A fix commit that touched the card's file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub(crate) struct FixCommit {
    /// The first 7 chars of the commit hash.
    pub(crate) sha: String,
    /// The author date, `YYYY-MM-DD` (UTC).
    pub(crate) date: String,
    pub(crate) subject: String,
}

/// An author of the card's file.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Owner {
    pub(crate) name: String,
    /// Commits of the file by this author.
    pub(crate) commits: usize,
    /// Share of the file's commits, `0.0..=100.0`.
    pub(crate) share_pct: f64,
}

/// The [`Count`] of each list on a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct CardCounts {
    pub(crate) owners: Count,
    pub(crate) partners: Count,
    pub(crate) fix_commits: Count,
}

/// The filter that left a named file out. A named file passes the default
/// excludes (#671), so only a user `--exclude` can leave it out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Excluded {
    User,
}

/// The commits that keep the card targets which only the default excludes
/// match (#671). Only the cards of `paths` read them: every other number
/// comes from the shared commits, which keep all excludes.
pub(crate) struct NamedExcluded {
    pub(crate) commits: Vec<CommitInfo>,
    /// The targets in the path form of the history.
    pub(crate) paths: HashSet<String>,
}

/// One card.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub(crate) struct Card {
    pub(crate) path: String,
    /// False when no counted commit touches the file.
    pub(crate) in_window: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) excluded: Option<Excluded>,
    /// Commits of the window that touch the file.
    pub(crate) commits: usize,
    pub(crate) counts: CardCounts,
    pub(crate) owners: Vec<Owner>,
    pub(crate) partners: Vec<Partner>,
    pub(crate) fix_commits: Vec<FixCommit>,
}

impl Card {
    /// The card of a file with no counted commits, with the filter if it matched.
    fn not_counted(path: String, excluded: Option<Excluded>) -> Self {
        let none = Count { total: 0, shown: 0 };
        Self {
            path,
            in_window: false,
            excluded,
            commits: 0,
            counts: CardCounts {
                owners: none,
                partners: none,
                fix_commits: none,
            },
            owners: Vec::new(),
            partners: Vec::new(),
            fix_commits: Vec::new(),
        }
    }
}

// ============================================================================
// Path arguments
// ============================================================================

/// Text that is safe to show on one diagnostic line or in decoded JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub(crate) struct DisplayText(String);

impl DisplayText {
    /// Replace unsafe characters without removing any text.
    #[must_use]
    pub(super) fn whole(text: &str) -> Self {
        Self(shown_path(text))
    }

    /// Keep the lookup message whole and limit only the Git detail.
    #[must_use]
    pub(super) fn git_toplevel_error(stderr: &str) -> Self {
        Self(format!(
            "git rev-parse --show-toplevel failed: {}",
            git_detail(stderr)
        ))
    }
}

impl std::fmt::Display for DisplayText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a file argument gives no card. `Outside`, `Root`, `NoRepository` and
/// `Git` hold the argument as typed. The other kinds hold the repo-relative
/// path. Each path is filtered for the terminal before it is stored.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TargetError {
    /// The path is not below the repository root, by text.
    Outside(DisplayText),
    /// The path is the repository root itself.
    Root(DisplayText),
    /// No repository holds the path.
    NoRepository(DisplayText),
    /// Git could not report the root for the folder of this path.
    Git {
        path: DisplayText,
        message: DisplayText,
    },
    /// The path is a folder: at HEAD, or only on disk.
    Folder { path: DisplayText, at_head: bool },
    /// The path is in no commit of HEAD or its history. `on_disk` is true
    /// when the disk has an entry at the path. `hint` is the one tracked
    /// path that is nearest by spelling, if any.
    NotCommitted {
        path: DisplayText,
        on_disk: bool,
        hint: Option<DisplayText>,
        from_cwd: Option<FromCwd>,
    },
}

/// A relative argument that skim joined to a cwd below the repository root
/// (#700).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FromCwd {
    typed: DisplayText,
    /// The argument as a repo-relative path, when HEAD has a file there: the
    /// reader most likely means that file.
    pub(crate) at_root: Option<String>,
}

impl FromCwd {
    /// `None` when `arg` is absolute, when the cwd is the repository root, or
    /// when a `..` in `arg` leaves the cwd.
    fn of(arg: &CardArg, tree: &HeadTree) -> Option<Self> {
        let typed = fold_dots(&arg.typed);
        let is_joined = !typed.starts_with('/')
            && arg
                .path
                .strip_suffix(&typed)
                .is_some_and(|prefix| prefix.ends_with('/'));
        is_joined.then(|| Self {
            typed: DisplayText::whole(&typed),
            at_root: at_head(&typed, tree).then_some(typed),
        })
    }
}

/// True when HEAD has a file at the repo-relative `path`.
fn at_head(path: &str, tree: &HeadTree) -> bool {
    [git_quoted(path, true), git_quoted(path, false)]
        .iter()
        .any(|form| tree.contains_key(form))
}

impl TargetError {
    fn kind(&self) -> &'static str {
        match self {
            Self::Outside(_) => "outside",
            Self::Root(_) => "root",
            Self::NoRepository(_) => "no_repository",
            Self::Git { .. } => "git_error",
            Self::Folder { .. } => "folder",
            Self::NotCommitted { .. } => "not_committed",
        }
    }
}

impl std::fmt::Display for TargetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Outside(shown) => write!(f, "'{shown}' is outside the repository root"),
            Self::Root(shown) => write!(f, "'{shown}' names the repository root, not a file"),
            Self::NoRepository(path) => write!(f, "'{path}' is in no git repository"),
            Self::Git { path, message } => write!(f, "'{path}': {message}"),
            Self::Folder { path, .. } => {
                write!(f, "'{path}' is a folder; a card takes one file")
            }
            Self::NotCommitted {
                path,
                on_disk,
                hint,
                from_cwd,
            } => {
                if *on_disk {
                    write!(
                        f,
                        "'{path}' is on disk but in no commit of HEAD or its history"
                    )?;
                } else {
                    write!(f, "'{path}' is not at HEAD or in the history of HEAD")?;
                }
                match (hint, from_cwd) {
                    (Some(hint), _) => write!(f, "; did you mean '{hint}'?"),
                    (None, Some(FromCwd { typed, .. })) => write!(
                        f,
                        "; '{typed}' resolves from the current folder: run from the \
                         repository root or give an absolute path"
                    ),
                    (None, None) => Ok(()),
                }
            }
        }
    }
}

impl std::error::Error for TargetError {}

/// A refused card argument and its position in the file list.
#[derive(Debug)]
pub(crate) struct CardFailure {
    pub(crate) index: usize,
    pub(crate) arg: DisplayText,
    pub(crate) error: TargetError,
}

impl Serialize for CardFailure {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut entry = serializer.serialize_struct("CardFailure", 4)?;
        entry.serialize_field("index", &self.index)?;
        entry.serialize_field("arg", &self.arg)?;
        entry.serialize_field("kind", self.error.kind())?;
        entry.serialize_field("message", &self.error.to_string())?;
        entry.end()
    }
}

/// Filter and cut only the first line of Git stderr.
#[must_use]
pub(super) fn git_detail(stderr: &str) -> DisplayText {
    DisplayText(sanitize(
        stderr.lines().next().unwrap_or_default(),
        CARD_TEXT_MAX_CHARS,
    ))
}

/// The largest spelling distance for a "did you mean" hint.
const HINT_MAX_EDITS: usize = 2;

/// Keep file targets at HEAD or in its history. Pair each refusal with the
/// original argument, so a typo cannot read as "not in history window".
/// For a shallow clone, the caller lets uncertain paths pass because it
/// cannot see the full history. It still refuses a folder.
pub(crate) fn check_targets<'a>(
    args: &'a [CardArg],
    tree: &HeadTree,
    off_tree: impl Fn(&str) -> OffTreeTarget,
) -> (Vec<String>, Vec<(&'a CardArg, TargetError)>) {
    let mut passed = Vec::with_capacity(args.len());
    let mut failed = Vec::new();
    for arg in args {
        let target = &arg.path;
        if at_head(target, tree) {
            passed.push(target.clone());
            continue;
        }
        let folder = format!("{target}/");
        let folder_at_head = tree.keys().any(|key| key.starts_with(&folder));
        let status = if folder_at_head {
            OffTreeTarget::Folder
        } else {
            off_tree(target)
        };
        let shown = || DisplayText::whole(target);
        let error = match status {
            OffTreeTarget::InHistory => {
                passed.push(target.clone());
                continue;
            }
            OffTreeTarget::Folder => TargetError::Folder {
                path: shown(),
                at_head: folder_at_head,
            },
            OffTreeTarget::OnDisk | OffTreeTarget::Missing => {
                let from_cwd = FromCwd::of(arg, tree);
                // The exact file at the root is a better answer than a near
                // spelling below the cwd.
                let is_at_root = from_cwd.as_ref().is_some_and(|f| f.at_root.is_some());
                TargetError::NotCommitted {
                    path: shown(),
                    on_disk: matches!(status, OffTreeTarget::OnDisk),
                    hint: nearest_path(target, tree)
                        .filter(|_| !is_at_root)
                        .map(DisplayText::whole),
                    from_cwd,
                }
            }
        };
        failed.push((arg, error));
    }
    (passed, failed)
}

/// The one tracked path within [`HINT_MAX_EDITS`] of `target`, or `None`
/// when no path or several paths are that near. A quoted key (a name with
/// bytes that git quotes) is never a hint.
fn nearest_path<'a>(target: &str, tree: &'a HeadTree) -> Option<&'a str> {
    let target_len = target.chars().count();
    let mut best: Option<(usize, &str)> = None;
    let mut tied = false;
    for key in tree.keys().filter(|key| !key.starts_with('"')) {
        if key.chars().count().abs_diff(target_len) > HINT_MAX_EDITS {
            continue;
        }
        let edits = crate::cmd::learn::levenshtein(target, key);
        if edits > HINT_MAX_EDITS {
            continue;
        }
        match best {
            Some((least, _)) if edits > least => {}
            Some((least, _)) if edits == least => tied = true,
            _ => {
                best = Some((edits, key));
                tied = false;
            }
        }
    }
    best.filter(|_| !tied).map(|(_, key)| key)
}

/// Map the file argument `arg` to a repo-relative path, by text only.
///
/// An absolute `arg` loses the `repo_root` prefix (the root as git reports
/// it); a relative `arg` gets the cwd `prefix` from
/// `git rev-parse --show-prefix` in front. Then `.`, `..` and repeated `/`
/// fold. There is no file system call: the file is never opened, and a
/// symlink in the path is not followed, so an absolute path through a
/// symlinked folder is refused. The shared containment check is the last
/// step: a path that is still absolute or that starts with `..` is outside
/// the root.
pub(crate) fn normalise_target(
    arg: &str,
    repo_root: &str,
    prefix: &str,
) -> Result<String, TargetError> {
    target_below(&joined(arg, prefix), repo_root, arg)
}

fn joined(arg: &str, prefix: &str) -> String {
    if Path::new(arg).is_absolute() {
        arg.to_owned()
    } else {
        format!("{prefix}{arg}")
    }
}

fn root_relative(path: &str, repo_root: &str) -> String {
    let folded = fold_dots(path);
    match below_root(&folded, repo_root) {
        Some(relative) => relative.to_owned(),
        None => folded,
    }
}

/// The absolute lexical key shared by all card checks. The base and prefix
/// identify the folder from which the argument was resolved.
pub(crate) fn target_key(arg: &str, base: &str, prefix: &str) -> String {
    if Path::new(arg).is_absolute() {
        fold_dots(arg)
    } else {
        fold_dots(&format!("{base}/{prefix}{arg}"))
    }
}

/// The repo-relative form of `path` (absolute, or relative to the root),
/// by text only, as in [`normalise_target`]. An error shows `arg`, the
/// argument as the user typed it.
pub(crate) fn target_below(path: &str, repo_root: &str, arg: &str) -> Result<String, TargetError> {
    let relative = root_relative(path, repo_root);
    let shown = || DisplayText::whole(arg);
    if !crate::cmd::is_repo_relative_safe(Path::new(&relative)) {
        return Err(TargetError::Outside(shown()));
    }
    if relative.is_empty() {
        return Err(TargetError::Root(shown()));
    }
    Ok(relative)
}

/// The file argument `arg` as an absolute path, by text only: a relative
/// `arg` goes below `cwd`, then `.`, `..` and repeated `/` fold as in
/// [`normalise_target`]. `cwd` must be absolute.
#[must_use]
pub(crate) fn absolute_arg(arg: &str, cwd: &str) -> String {
    debug_assert!(Path::new(cwd).is_absolute(), "the cwd is absolute");
    target_key(arg, cwd, "")
}

/// Fold the `.` and `..` components and the repeated `/` of `path`, by
/// text. A leading `/` stays. A `..` with no folder before it stays too, so
/// the containment check refuses the path.
fn fold_dots(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." if parts.last().is_some_and(|last| *last != "..") => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    let body = parts.join("/");
    if path.starts_with('/') {
        format!("/{body}")
    } else {
        body
    }
}

/// The part of the absolute `path` below `root`: empty for the root itself,
/// `None` when `path` is not under `root`. A root with no name gives `None`.
fn below_root<'p>(path: &'p str, root: &str) -> Option<&'p str> {
    let root = root.trim_end_matches('/');
    if root.is_empty() {
        return None;
    }
    let rest = path.strip_prefix(root)?;
    if rest.is_empty() {
        return Some(rest);
    }
    rest.strip_prefix('/')
}

/// `path` as git writes it in its numstat output.
///
/// A path with a byte that git quotes goes in `"..."`, and each such byte
/// becomes a C escape (`\t`, `\"`, `\\`, ...) or a 3-digit octal escape. git
/// quotes the control bytes, `"` and `\`; with `quote_non_ascii` (git's
/// default `core.quotePath`) it quotes every byte from 0x80 too.
pub(crate) fn git_quoted(path: &str, quote_non_ascii: bool) -> String {
    let quotes =
        |b: u8| b < 0x20 || b == b'"' || b == b'\\' || b == 0x7f || (quote_non_ascii && b >= 0x80);
    if !path.bytes().any(quotes) {
        return path.to_string();
    }
    let mut out = String::with_capacity(path.len() + 8);
    out.push('"');
    for ch in path.chars() {
        let mut buf = [0u8; 4];
        let bytes = ch.encode_utf8(&mut buf).as_bytes();
        if !bytes.iter().copied().any(quotes) {
            out.push(ch);
            continue;
        }
        for &b in bytes {
            match b {
                0x07 => out.push_str("\\a"),
                0x08 => out.push_str("\\b"),
                b'\t' => out.push_str("\\t"),
                b'\n' => out.push_str("\\n"),
                0x0b => out.push_str("\\v"),
                0x0c => out.push_str("\\f"),
                b'\r' => out.push_str("\\r"),
                b'"' => out.push_str("\\\""),
                b'\\' => out.push_str("\\\\"),
                _ => out.push_str(&format!("\\{b:03o}")),
            }
        }
    }
    out.push('"');
    out
}

/// Each normalised target in the path form of the window's history.
///
/// git quotes unusual names in its numstat output, and with
/// `core.quotePath` off it keeps the bytes from 0x80 as they are. A target
/// takes the first of the two forms that the history holds, else git's
/// default quoted form.
#[must_use]
pub(crate) fn history_paths(targets: &[String], files: &[FileMetrics]) -> Vec<String> {
    let known: HashSet<&str> = files.iter().map(|f| f.path.as_str()).collect();
    targets
        .iter()
        .map(|target| {
            let quoted = git_quoted(target, true);
            if known.contains(quoted.as_str()) {
                return quoted;
            }
            let high_bytes_kept = git_quoted(target, false);
            if known.contains(high_bytes_kept.as_str()) {
                high_bytes_kept
            } else {
                quoted
            }
        })
        .collect()
}

// ============================================================================
// Sanitizer
// ============================================================================

/// True for a char that can change how a terminal shows the text around
/// it, or that shows nothing: every control char (C0, DEL and C1), the
/// Unicode bidi and line separator controls, each Unicode format char
/// (category Cf) that has no glyph of its own, and the whole tag block.
fn is_unsafe_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            // Bidi controls and line separators.
            '\u{061C}'
                | '\u{200E}'
                | '\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2066}'..='\u{206F}'
                | '\u{2028}'
                | '\u{2029}'
                // Invisible format chars: soft hyphen, zero-width chars,
                // word joiner and invisible operators, byte order mark,
                // annotation marks, and the joiners and controls of some
                // scripts and of music notation.
                | '\u{00AD}'
                | '\u{180E}'
                | '\u{200B}'..='\u{200D}'
                | '\u{2060}'..='\u{2064}'
                | '\u{FEFF}'
                | '\u{FFF9}'..='\u{FFFB}'
                | '\u{13430}'..='\u{1343F}'
                | '\u{1BCA0}'..='\u{1BCA3}'
                | '\u{1D173}'..='\u{1D17A}'
                // Tag chars: they show nothing, but each one maps to an
                // ASCII char.
                | '\u{E0000}'..='\u{E007F}'
        )
}

/// `s` with each unsafe char replaced by U+FFFD, cut to `max_chars` chars.
///
/// A cut string ends in [`CUT_MARK`], inside the `max_chars`. The cut
/// counts chars, never bytes, so it never splits a multibyte char. Never
/// lower or remove this guard or its tests: card text comes from the
/// repository's history.
#[must_use]
pub(crate) fn sanitize(s: &str, max_chars: usize) -> String {
    debug_assert!(max_chars >= CUT_MARK.len(), "the limit holds the cut mark");
    let safe = s.chars().map(|c| {
        if is_unsafe_char(c) {
            char::REPLACEMENT_CHARACTER
        } else {
            c
        }
    });
    if s.chars().count() <= max_chars {
        return safe.collect();
    }
    let mut cut: String = safe
        .take(max_chars.saturating_sub(CUT_MARK.len()))
        .collect();
    cut.push_str(CUT_MARK);
    cut
}

/// The form of a full path in heatmap views.
#[must_use]
pub(super) fn shown_path(path: &str) -> String {
    sanitize(path, usize::MAX)
}

pub(super) fn serialize_path<S: Serializer>(path: &str, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&shown_path(path))
}

/// The first [`SHORT_SHA_CHARS`] chars of `hash`, or all of a shorter
/// hash.
fn short_sha(hash: &str) -> &str {
    hash.get(..SHORT_SHA_CHARS).unwrap_or(hash)
}

// ============================================================================
// Cards
// ============================================================================

/// One card for each of the first `caps.cards` targets, in argument order.
///
/// `targets` are in the path form of the history (see [`history_paths`]).
/// The partners come from each file's blast radius, so the pair gates and
/// the confidence are the ones of the coupling metric; this module counts
/// no pairs. The section total is the count of all targets. The second
/// result has one large-commit count per card, in the same order as the rows.
/// A target in `named` takes its commits from that set.
#[must_use]
pub(crate) fn build_cards(
    commits: &[CommitInfo],
    named: Option<&NamedExcluded>,
    result: &HeatmapResult,
    targets: &[String],
    caps: ListCaps,
    excludes: &Excludes,
) -> (Section<Card>, Vec<usize>) {
    let shown = targets.get(..caps.cards).unwrap_or(targets);
    let shared = commits_touching(commits, shown);
    let kept = named.map(|named| (&named.paths, commits_touching(&named.commits, shown)));
    let (rows, counts) = shown
        .iter()
        .map(|target| {
            let metrics = result.files.iter().find(|f| f.path == *target);
            let touching = match &kept {
                Some((paths, touching)) if paths.contains(target) => touching,
                _ => &shared,
            };
            let touched = touching.get(target.as_str()).map_or(&[][..], Vec::as_slice);
            match metrics {
                Some(metrics) => (
                    card_of(metrics, touched, caps),
                    large_commits_touching(touched),
                ),
                None => (
                    Card::not_counted(
                        shown_path(target),
                        (excludes.excluded_by(target) == Some(ExcludeReason::User))
                            .then_some(Excluded::User),
                    ),
                    0,
                ),
            }
        })
        .unzip();
    (
        Section {
            rows,
            total: targets.len(),
            left_out: 0,
        },
        counts,
    )
}

/// Count large commits in one target's deduplicated touch list.
#[must_use]
fn large_commits_touching(touched: &[&CommitInfo]) -> usize {
    touched
        .iter()
        .filter(|commit| is_large_commit(commit))
        .count()
}

/// The commits that touch each target, in history order, each commit once.
/// One pass over the commits for all targets.
fn commits_touching<'t, 'c>(
    commits: &'c [CommitInfo],
    targets: &'t [String],
) -> HashMap<&'t str, Vec<&'c CommitInfo>> {
    let mut touching: HashMap<&str, Vec<&CommitInfo>> =
        targets.iter().map(|t| (t.as_str(), Vec::new())).collect();
    for commit in commits {
        for file in &commit.changed_files {
            if let Some(list) = touching.get_mut(file.path_str().as_ref())
                && !list.last().is_some_and(|last| std::ptr::eq(*last, commit))
            {
                list.push(commit);
            }
        }
    }
    touching
}

/// The card of a file in the window.
fn card_of(metrics: &FileMetrics, touched: &[&CommitInfo], caps: ListCaps) -> Card {
    let (owners, owner_count) = capped(owners_of(touched), caps.owners);
    let (partners, partner_count) = capped(partners_of(&metrics.blast_radius), caps.partners);
    let (fix_commits, fix_count) = capped(fix_commits_of(touched), caps.fix_commits);
    Card {
        path: shown_path(&metrics.path),
        in_window: true,
        excluded: None,
        commits: metrics.churn.commits,
        counts: CardCounts {
            owners: owner_count,
            partners: partner_count,
            fix_commits: fix_count,
        },
        owners,
        partners,
        fix_commits,
    }
}

/// The first `cap` of `rows`, and their [`Count`].
fn capped<T>(mut rows: Vec<T>, cap: usize) -> (Vec<T>, Count) {
    let total = rows.len();
    rows.truncate(cap);
    let count = Count {
        total,
        shown: rows.len(),
    };
    (rows, count)
}

/// The authors of `touched`, most commits first, then by name. Empty when
/// the file has fewer than [`MIN_OWNERS`] distinct authors.
fn owners_of(touched: &[&CommitInfo]) -> Vec<Owner> {
    let mut by_author: HashMap<&str, usize> = HashMap::new();
    for commit in touched {
        *by_author.entry(commit.author.as_str()).or_insert(0) += 1;
    }
    if by_author.len() < MIN_OWNERS {
        return Vec::new();
    }
    let mut ranked: Vec<(&str, usize)> = by_author.into_iter().collect();
    ranked.sort_by(|x, y| y.1.cmp(&x.1).then_with(|| x.0.cmp(y.0)));
    let file_commits = touched.len() as f64;
    ranked
        .into_iter()
        .map(|(name, commits)| Owner {
            name: sanitize(name, CARD_TEXT_MAX_CHARS),
            commits,
            share_pct: commits as f64 / file_commits * 100.0,
        })
        .collect()
}

/// The partners of a blast radius in card order: test files first, then
/// confidence desc, support desc and path asc.
fn partners_of(blast_radius: &[CouplingEntry]) -> Vec<Partner> {
    let mut ranked: Vec<&CouplingEntry> = blast_radius.iter().collect();
    ranked.sort_by(|x, y| partner_order(x, y));
    ranked
        .into_iter()
        .map(|entry| Partner {
            path: sanitize(&entry.path, CARD_TEXT_MAX_CHARS),
            confidence: entry.confidence,
            support: entry.support,
            test: is_test_partner(&entry.path),
        })
        .collect()
}

fn partner_order(x: &CouplingEntry, y: &CouplingEntry) -> Ordering {
    is_test_partner(&y.path)
        .cmp(&is_test_partner(&x.path))
        .then_with(|| y.confidence.total_cmp(&x.confidence))
        .then_with(|| y.support.cmp(&x.support))
        .then_with(|| x.path.cmp(&y.path))
}

/// True when the partner `path` (a git-quoted path keeps its quotes) is a
/// test file.
fn is_test_partner(path: &str) -> bool {
    noise::is_test_path(without_quotes(path).0)
}

/// The fix commits of `touched`, newest first, then by hash.
fn fix_commits_of(touched: &[&CommitInfo]) -> Vec<FixCommit> {
    let mut fixes: Vec<&CommitInfo> = touched
        .iter()
        .copied()
        .filter(|c| super::metrics::is_fix_commit(&c.message))
        .collect();
    fixes.sort_by(|x, y| {
        y.timestamp
            .cmp(&x.timestamp)
            .then_with(|| x.hash.cmp(&y.hash))
    });
    fixes
        .into_iter()
        .map(|c| FixCommit {
            sha: short_sha(&c.hash).to_string(),
            date: u64::try_from(c.timestamp).map_or_else(|_| "unknown".to_string(), format_epoch),
            subject: sanitize(&c.message, CARD_TEXT_MAX_CHARS),
        })
        .collect()
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use crate::cmd::heatmap::types::{
        AuthorMetrics, ChurnMetrics, CouplingEntry, FileChangeInfo, FixRiskMetrics, WindowInfo,
    };
    use crate::cmd::heatmap::view::ViewSpec;

    const ROOT: &str = "/work/repo";

    fn default_caps() -> ListCaps {
        ViewSpec {
            detail: None,
            top: None,
            include_docs: false,
        }
        .lists()
    }

    // -----------------------------------------------------------------------
    // Path arguments
    // -----------------------------------------------------------------------

    #[test]
    fn test_normalise_maps_every_form_of_one_file_to_one_path() {
        let forms = [
            ("src/core.rs", ""),
            ("./src/core.rs", ""),
            ("/work/repo/src/core.rs", ""),
            ("/work/repo/src/core.rs", "tests/"),
            ("core.rs", "src/"),
            ("./core.rs", "src/"),
            ("../src/core.rs", "tests/"),
            ("src/../src/./core.rs", ""),
            ("src//core.rs", ""),
            ("/work/repo/tests/../src/core.rs", ""),
        ];
        for (arg, prefix) in forms {
            assert_eq!(
                normalise_target(arg, ROOT, prefix).unwrap(),
                "src/core.rs",
                "{arg} from {prefix:?}"
            );
        }
        // The root path from git may end in `/`.
        assert_eq!(
            normalise_target("/work/repo/src/core.rs", "/work/repo/", "").unwrap(),
            "src/core.rs"
        );
    }

    #[test]
    fn test_normalise_refuses_paths_outside_the_root() {
        let outside = [
            ("../outside.rs", ""),
            ("../../outside.rs", "src/"),
            ("src/../../outside.rs", ""),
            ("/etc/hosts", ""),
            ("/work/repository/src/core.rs", ""),
            ("/work/repo/../other/x.rs", ""),
            ("/work", ""),
        ];
        for (arg, prefix) in outside {
            let err = normalise_target(arg, ROOT, prefix).unwrap_err().to_string();
            assert_eq!(
                err,
                format!("'{arg}' is outside the repository root"),
                "{arg} from {prefix:?}"
            );
        }
    }

    #[test]
    fn test_normalise_refuses_the_root_itself() {
        for (arg, prefix) in [(".", ""), ("/work/repo", ""), ("..", "src/")] {
            let err = normalise_target(arg, ROOT, prefix).unwrap_err().to_string();
            assert_eq!(
                err,
                format!("'{arg}' names the repository root, not a file"),
                "{arg} from {prefix:?}"
            );
        }
    }

    #[test]
    fn test_target_below_names_the_typed_arg_in_each_error() {
        assert_eq!(
            target_below("/work/repo/src/x.rs", ROOT, "../repo/src/x.rs"),
            Ok("src/x.rs".to_string())
        );
        assert_eq!(
            target_below("/elsewhere/x.rs", ROOT, "../../elsewhere/x.rs"),
            Err(TargetError::Outside(DisplayText::whole(
                "../../elsewhere/x.rs"
            )))
        );
        assert_eq!(
            target_below("/work/repo", ROOT, "../repo"),
            Err(TargetError::Root(DisplayText::whole("../repo")))
        );
    }

    fn head_tree(paths: &[&str]) -> HeadTree {
        paths
            .iter()
            .map(|p| {
                (
                    p.to_string(),
                    crate::cmd::heatmap::git_source::HeadEntry::Other,
                )
            })
            .collect()
    }

    fn check(target: &str, off_tree: OffTreeTarget) -> Result<(), TargetError> {
        let tree = head_tree(&[
            "scripts/live_usage.py",
            "scripts/report.py",
            "src/a.rs",
            "src/b.rs",
            "\"caf\\303\\251.rs\"",
        ]);
        let args = CardArg::list([target.to_owned()]);
        let (_, failed) = check_targets(&args, &tree, |_| off_tree);
        failed
            .into_iter()
            .next()
            .map_or(Ok(()), |(_, error)| Err(error))
    }

    fn not_committed(path: &str, on_disk: bool, hint: Option<&str>) -> Result<(), TargetError> {
        Err(TargetError::NotCommitted {
            path: DisplayText::whole(path),
            on_disk,
            hint: hint.map(DisplayText::whole),
            from_cwd: None,
        })
    }

    #[test]
    fn test_check_targets_passes_a_file_at_head_and_a_file_in_history() {
        for off_tree in [
            OffTreeTarget::Missing,
            OffTreeTarget::OnDisk,
            OffTreeTarget::Folder,
        ] {
            assert_eq!(check("src/a.rs", off_tree), Ok(()), "{off_tree:?}");
        }
        // A quoted key matches the target in its quoted form.
        assert_eq!(check("café.rs", OffTreeTarget::Missing), Ok(()));
        // Deleted or renamed before HEAD: the card keeps its history view.
        assert_eq!(check("old/gone.rs", OffTreeTarget::InHistory), Ok(()));
    }

    #[test]
    fn test_check_targets_refuses_a_folder_a_file_on_disk_only_and_a_typo() {
        // A folder at HEAD is found from the tree, before any disk check.
        assert_eq!(
            check("scripts", OffTreeTarget::InHistory),
            Err(TargetError::Folder {
                path: DisplayText::whole("scripts"),
                at_head: true
            })
        );
        assert_eq!(
            check("build", OffTreeTarget::Folder),
            Err(TargetError::Folder {
                path: DisplayText::whole("build"),
                at_head: false
            })
        );
        assert_eq!(
            check("notes.txt", OffTreeTarget::OnDisk)
                .unwrap_err()
                .to_string(),
            "'notes.txt' is on disk but in no commit of HEAD or its history"
        );
        // A name that differs in case only also gets the hint.
        assert_eq!(
            check("SRC/A.rs", OffTreeTarget::OnDisk),
            not_committed("SRC/A.rs", true, None)
        );
        assert_eq!(
            check("scripts/Report.py", OffTreeTarget::OnDisk),
            not_committed("scripts/Report.py", true, Some("scripts/report.py"))
        );
        let err = check("scripts/live-usage.py", OffTreeTarget::Missing).unwrap_err();
        assert_eq!(
            err.to_string(),
            "'scripts/live-usage.py' is not at HEAD or in the history of HEAD; did you mean 'scripts/live_usage.py'?"
        );
    }

    #[test]
    fn test_check_targets_gives_a_hint_only_for_one_near_path() {
        // Two paths at one edit: no hint, because skim would guess.
        assert_eq!(
            check("src/c.rs", OffTreeTarget::Missing),
            not_committed("src/c.rs", false, None)
        );
        // No path within the edit limit.
        assert_eq!(
            check("docs/guide.md", OffTreeTarget::Missing)
                .unwrap_err()
                .to_string(),
            "'docs/guide.md' is not at HEAD or in the history of HEAD"
        );
        // A quoted key is never a hint.
        assert_eq!(
            check("cafe.rs", OffTreeTarget::Missing),
            not_committed("cafe.rs", false, None)
        );
    }

    #[test]
    fn test_check_targets_sanitizes_the_path_in_the_message() {
        let err = check("a\u{1b}[2Jb.rs", OffTreeTarget::Missing).unwrap_err();
        let text = err.to_string();
        assert!(!text.contains('\u{1b}'), "{text:?}");
        assert!(
            text.starts_with("'a\u{fffd}[2Jb.rs' is not at HEAD"),
            "{text:?}"
        );
    }

    #[test]
    fn test_check_targets_keeps_all_passes_and_failures_in_order() {
        let tree = head_tree(&["src/a.rs"]);
        let args = CardArg::list(["x.rs", "src/a.rs", "y", "old.rs"].map(str::to_owned));
        let probes = std::cell::RefCell::new(Vec::new());
        let (passed, failed) = check_targets(&args, &tree, |path| {
            probes.borrow_mut().push(path.to_owned());
            match path {
                "x.rs" => OffTreeTarget::OnDisk,
                "y" => OffTreeTarget::Folder,
                _ => OffTreeTarget::InHistory,
            }
        });
        assert_eq!(probes.into_inner(), ["x.rs", "y", "old.rs"]);
        assert_eq!(passed, ["src/a.rs", "old.rs"]);
        assert_eq!(
            failed,
            [
                (
                    &args[0],
                    TargetError::NotCommitted {
                        path: DisplayText::whole("x.rs"),
                        on_disk: true,
                        hint: None,
                        from_cwd: None
                    }
                ),
                (
                    &args[2],
                    TargetError::Folder {
                        path: DisplayText::whole("y"),
                        at_head: false
                    }
                ),
            ]
        );
    }

    #[test]
    fn test_git_detail_is_filtered_cut_and_one_line() {
        assert_eq!(
            git_detail("\u{1b}\u{202e}first line\nsecond line").to_string(),
            "\u{fffd}\u{fffd}first line"
        );
        let first = "é".repeat(67);
        let input = format!("\u{1b}\u{202e}{first}long\nsecond line");
        let detail = git_detail(&input).to_string();
        assert_eq!(detail, format!("\u{fffd}\u{fffd}{first}..."));
        assert_eq!(detail.chars().count(), 72);
    }

    #[test]
    fn test_target_key_matches_relative_and_absolute_paths() {
        for (arg, root, prefix, expected) in [
            (".", ROOT, "", ROOT),
            ("./", ROOT, "", ROOT),
            (ROOT, ROOT, "", ROOT),
            ("a/../b", ROOT, "src/", "/work/repo/src/b"),
            ("/work/repo/src/b", ROOT, "src/", "/work/repo/src/b"),
            ("../b/x", "/work/a", "", "/work/b/x"),
            ("/work/b/x", "/work/a", "", "/work/b/x"),
        ] {
            assert_eq!(target_key(arg, root, prefix), expected, "{arg}");
        }
    }

    #[test]
    fn test_target_errors_show_full_filtered_paths_and_hints() {
        let stem = "a".repeat(84);
        let path = format!("{stem}\u{1b}\u{202e}a.rs");
        let shown = format!("{stem}\u{fffd}\u{fffd}a.rs");
        let hint = format!("{stem}\u{1b}\u{202e}b.rs");
        let shown_hint = format!("{stem}\u{fffd}\u{fffd}b.rs");
        let tree = head_tree(&[&hint]);
        for (off_tree, text) in [
            (
                OffTreeTarget::Missing,
                "is not at HEAD or in the history of HEAD",
            ),
            (
                OffTreeTarget::OnDisk,
                "is on disk but in no commit of HEAD or its history",
            ),
        ] {
            let args = CardArg::list([path.clone()]);
            let (_, mut failed) = check_targets(&args, &tree, |_| off_tree);
            let (arg, error) = failed.pop().expect("one error");
            let failure = CardFailure {
                index: arg.index,
                arg: DisplayText::whole(&arg.typed),
                error,
            };
            let message = format!("'{shown}' {text}; did you mean '{shown_hint}'?");
            assert_eq!(failure.error.to_string(), message);
            let json: serde_json::Value =
                serde_json::from_str(&serde_json::to_string(&failure).unwrap()).unwrap();
            assert_eq!(json["arg"], shown);
            assert_eq!(json["message"], message);
        }
        assert_eq!(
            first_target_error(&path, &tree, OffTreeTarget::Folder),
            format!("'{shown}' is a folder; a card takes one file")
        );
        assert_eq!(
            target_below("/outside", ROOT, &path)
                .unwrap_err()
                .to_string(),
            format!("'{shown}' is outside the repository root")
        );
        assert_eq!(
            target_below(ROOT, ROOT, &path).unwrap_err().to_string(),
            format!("'{shown}' names the repository root, not a file")
        );
    }

    fn first_target_error(path: &str, tree: &HeadTree, off_tree: OffTreeTarget) -> String {
        let args = CardArg::list([path.into()]);
        let (_, failed) = check_targets(&args, tree, |_| off_tree);
        let [(_, error)] = &failed[..] else {
            panic!("expected one error, got {failed:?}");
        };
        error.to_string()
    }

    #[test]
    fn test_absolute_arg_joins_a_relative_arg_to_the_cwd_and_folds_it() {
        for (arg, expected) in [
            ("src/main.rs", "/work/repo/src/main.rs"),
            ("./src//main.rs", "/work/repo/src/main.rs"),
            ("../other/lib.rs", "/work/other/lib.rs"),
            ("/abs/./x/../y.rs", "/abs/y.rs"),
            // A `..` above `/` stays, as in `normalise_target`.
            ("../../../../x.rs", "/../../x.rs"),
        ] {
            assert_eq!(absolute_arg(arg, "/work/repo"), expected, "{arg}");
        }
    }

    #[test]
    fn test_git_quoted_follows_the_numstat_path_form() {
        assert_eq!(git_quoted("src/main.rs", true), "src/main.rs");
        assert_eq!(git_quoted("src/a b.rs", true), "src/a b.rs");
        assert_eq!(git_quoted("src/café.rs", true), r#""src/caf\303\251.rs""#);
        assert_eq!(git_quoted("src/café.rs", false), "src/café.rs");
        assert_eq!(git_quoted("src/a\tb.rs", false), r#""src/a\tb.rs""#);
        assert_eq!(git_quoted("src/q\"x\\y.rs", true), r#""src/q\"x\\y.rs""#);
        assert_eq!(git_quoted("src/d\u{7f}e.rs", true), r#""src/d\177e.rs""#);
        assert_eq!(
            git_quoted("a\u{7}\u{8}\n\u{b}\u{c}\r\u{1b}", true),
            r#""a\a\b\n\v\f\r\033""#
        );
    }

    fn metrics(path: &str, commits: usize) -> FileMetrics {
        FileMetrics {
            lines: 0,
            path: path.to_string(),
            churn: ChurnMetrics { commits, rate: 0.0 },
            stability_score: 50,
            authors: AuthorMetrics::default(),
            fix_risk: FixRiskMetrics::default(),
            blast_radius: Vec::new(),
        }
    }

    #[test]
    fn test_history_paths_use_the_form_that_the_history_holds() {
        let targets = vec!["src/café.rs".to_string(), "src/main.rs".to_string()];
        let quoted = [metrics(r#""src/caf\303\251.rs""#, 1)];
        assert_eq!(
            history_paths(&targets, &quoted),
            [r#""src/caf\303\251.rs""#, "src/main.rs"]
        );
        // `core.quotePath` off: the history keeps the bytes from 0x80.
        let raw = [metrics("src/café.rs", 1)];
        assert_eq!(
            history_paths(&targets, &raw),
            ["src/café.rs", "src/main.rs"]
        );
        // Not in the history: the default quoted form.
        assert_eq!(
            history_paths(&targets, &[]),
            [r#""src/caf\303\251.rs""#, "src/main.rs"]
        );
    }

    // -----------------------------------------------------------------------
    // Sanitizer
    // -----------------------------------------------------------------------

    #[test]
    fn test_sanitize_replaces_control_and_bidi_chars_with_exact_bytes() {
        let input = "a\u{1b}[31mb\u{1b}]0;title c\rd\u{202E}e\u{2066}f";
        let expected = "a\u{FFFD}[31mb\u{FFFD}]0;title c\u{FFFD}d\u{FFFD}e\u{FFFD}f";
        assert_eq!(
            sanitize(input, CARD_TEXT_MAX_CHARS).as_bytes(),
            expected.as_bytes()
        );
    }

    #[test]
    fn test_sanitize_replaces_every_listed_char() {
        let listed = [
            '\u{0}', '\u{7}', '\u{9}', '\n', '\u{7f}', '\u{85}', '\u{9b}', '\u{61c}', '\u{200e}',
            '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', '\u{2066}',
            '\u{2067}', '\u{2068}', '\u{2069}', '\u{2028}', '\u{2029}',
        ];
        for c in listed {
            assert_eq!(
                sanitize(&format!("x{c}y"), 72),
                "x\u{FFFD}y",
                "U+{:04X}",
                c as u32
            );
        }
        assert_eq!(sanitize("fix: café ✓ 日本", 72), "fix: café ✓ 日本");
    }

    #[test]
    fn test_sanitize_replaces_invisible_format_chars_with_exact_bytes() {
        let input = "a\u{200B}b\u{200C}c\u{200D}d\u{2060}e\u{FEFF}f\u{AD}g";
        let expected = "a\u{FFFD}b\u{FFFD}c\u{FFFD}d\u{FFFD}e\u{FFFD}f\u{FFFD}g";
        assert_eq!(
            sanitize(input, CARD_TEXT_MAX_CHARS).as_bytes(),
            expected.as_bytes()
        );
    }

    #[test]
    fn test_sanitize_replaces_each_tag_char_with_exact_bytes() {
        // Tag chars that spell "hi", between a language tag and a cancel tag.
        let input = "ok\u{E0001}\u{E0068}\u{E0069}\u{E007F}.";
        let expected = "ok\u{FFFD}\u{FFFD}\u{FFFD}\u{FFFD}.";
        assert_eq!(
            sanitize(input, CARD_TEXT_MAX_CHARS).as_bytes(),
            expected.as_bytes()
        );
    }

    #[test]
    fn test_sanitize_replaces_the_first_and_last_char_of_each_format_range() {
        let listed = [
            '\u{ad}',
            '\u{180e}',
            '\u{200b}',
            '\u{200d}',
            '\u{2060}',
            '\u{2064}',
            '\u{206a}',
            '\u{206f}',
            '\u{feff}',
            '\u{fff9}',
            '\u{fffb}',
            '\u{13430}',
            '\u{1343f}',
            '\u{1bca0}',
            '\u{1bca3}',
            '\u{1d173}',
            '\u{1d17a}',
            '\u{e0000}',
            '\u{e007f}',
        ];
        for c in listed {
            assert_eq!(
                sanitize(&format!("x{c}y"), 72),
                "x\u{FFFD}y",
                "U+{:04X}",
                c as u32
            );
        }
        // Visible neighbours of those ranges stay as they are.
        assert_eq!(sanitize("¬®‐\u{FFFC}", 72), "¬®‐\u{FFFC}");
    }

    #[test]
    fn test_sanitize_cuts_a_multibyte_subject_by_char() {
        let subject = "é".repeat(100);
        let cut = sanitize(&subject, CARD_TEXT_MAX_CHARS);
        assert_eq!(cut.chars().count(), CARD_TEXT_MAX_CHARS);
        assert_eq!(cut, format!("{}...", "é".repeat(69)));
        // At the limit: no cut.
        let exact = "日".repeat(72);
        assert_eq!(sanitize(&exact, CARD_TEXT_MAX_CHARS), exact);
    }

    #[test]
    fn test_short_sha_takes_seven_chars_without_a_panic() {
        assert_eq!(short_sha(&"a".repeat(40)), "aaaaaaa");
        assert_eq!(short_sha("abc"), "abc");
        assert_eq!(short_sha("ééééééé"), "ééééééé");
    }

    // -----------------------------------------------------------------------
    // Cards
    // -----------------------------------------------------------------------

    fn commit(n: u8, author: &str, message: &str, timestamp: i64, files: &[&str]) -> CommitInfo {
        CommitInfo {
            hash: format!("{n:02x}").repeat(20),
            timestamp,
            author: author.to_string(),
            message: message.to_string(),
            changed_files: files
                .iter()
                .map(|p| FileChangeInfo {
                    path: std::path::PathBuf::from(p),
                    additions: 1,
                    deletions: 0,
                })
                .collect(),
        }
    }

    fn partner(path: &str, confidence: f64, support: usize) -> CouplingEntry {
        CouplingEntry {
            path: path.to_string(),
            confidence,
            support,
        }
    }

    fn result_with(files: Vec<FileMetrics>) -> HeatmapResult {
        HeatmapResult {
            not_at_head: 0,
            generated_at: "2026-11-12".to_string(),
            repository: "/work/repo".to_string(),
            window: WindowInfo {
                mode: "dual".to_string(),
                since: "2026-08-14".to_string(),
                until: "2026-11-12".to_string(),
                commits_analyzed: 9,
                effective_strategy: None,
            },
            files,
            modules: Vec::new(),
            coupling_graph: Vec::new(),
            excluded_patterns: Vec::new(),
            warnings: Vec::new(),
            file_targets: None,
            fix_commits_total: 0,
            window_authors: 2,
        }
    }

    const DAY: i64 = 86_400;

    fn build_cards(
        commits: &[CommitInfo],
        result: &HeatmapResult,
        targets: &[String],
        caps: ListCaps,
    ) -> Section<Card> {
        let excludes = Excludes::new(false, &[]).unwrap();
        super::build_cards(commits, None, result, targets, caps, &excludes).0
    }

    #[test]
    fn test_card_counts_only_large_commits_and_counts_each_commit_once() {
        let mut files = ["src/core.rs"; 51];
        files[2] = "src/small.rs";
        let commits = [
            commit(1, "Ann", "feat: large", DAY, &files),
            commit(2, "Ann", "feat: small", 2 * DAY, &["src/core.rs"; 50]),
        ];
        let result = result_with(vec![metrics("src/core.rs", 2), metrics("src/small.rs", 1)]);
        let (_, counts) = super::build_cards(
            &commits,
            None,
            &result,
            &[
                "src/core.rs".into(),
                "a.rs".into(),
                "b.rs".into(),
                "c.rs".into(),
                "d.rs".into(),
                "src/small.rs".into(),
            ],
            default_caps(),
            &Excludes::new(false, &[]).unwrap(),
        );
        assert_eq!(counts, [1, 0, 0, 0, 0]);
    }

    #[test]
    fn test_card_ranks_test_partners_first_then_confidence_support_and_path() {
        let mut core = metrics("src/core.rs", 6);
        core.blast_radius = vec![
            partner("src/b.rs", 0.9, 4),
            partner("src/a.rs", 0.9, 4),
            partner("src/c.rs", 0.9, 5),
            partner("tests/core_test.rs", 0.6, 3),
            partner("src/d.rs", 0.95, 3),
        ];
        let result = result_with(vec![core]);
        let cards = build_cards(&[], &result, &["src/core.rs".to_string()], default_caps());

        let card = &cards.rows[0];
        let order: Vec<(&str, bool)> = card
            .partners
            .iter()
            .map(|p| (p.path.as_str(), p.test))
            .collect();
        assert_eq!(
            order,
            [
                ("tests/core_test.rs", true),
                ("src/d.rs", false),
                ("src/c.rs", false),
                ("src/a.rs", false),
            ]
        );
        assert_eq!(card.counts.partners, Count { total: 5, shown: 4 });
    }

    /// git writes a non-ASCII name in quotes, so the first folder of the
    /// raw text is `"tests`. The partner is still a test file.
    #[test]
    fn test_card_ranks_a_git_quoted_test_partner_first() {
        let quoted_test = r#""tests/caf\303\251.rs""#;
        let mut core = metrics("src/core.rs", 6);
        core.blast_radius = vec![partner("src/a.rs", 0.9, 4), partner(quoted_test, 0.5, 3)];
        let result = result_with(vec![core]);
        let cards = build_cards(&[], &result, &["src/core.rs".to_string()], default_caps());

        let order: Vec<(&str, bool)> = cards.rows[0]
            .partners
            .iter()
            .map(|p| (p.path.as_str(), p.test))
            .collect();
        assert_eq!(order, [(quoted_test, true), ("src/a.rs", false)]);
    }

    #[test]
    fn test_card_lists_fix_commits_newest_first_then_by_hash() {
        let commits = [
            commit(1, "Ann", "fix: one", DAY, &["src/core.rs"]),
            commit(2, "Ann", "feat: two", 2 * DAY, &["src/core.rs"]),
            commit(4, "Ann", "fix: four", 3 * DAY, &["src/core.rs"]),
            commit(3, "Ann", "fix: three", 3 * DAY, &["src/core.rs"]),
            commit(5, "Ann", "fix: other file", 4 * DAY, &["src/other.rs"]),
            commit(6, "Ann", "fix: five", 5 * DAY, &["src/core.rs"]),
        ];
        let result = result_with(vec![metrics("src/core.rs", 5)]);
        let cards = build_cards(
            &commits,
            &result,
            &["src/core.rs".to_string()],
            default_caps(),
        );

        let card = &cards.rows[0];
        assert_eq!(
            card.fix_commits,
            [
                FixCommit {
                    sha: "0606060".to_string(),
                    date: "1970-01-06".to_string(),
                    subject: "fix: five".to_string(),
                },
                FixCommit {
                    sha: "0303030".to_string(),
                    date: "1970-01-04".to_string(),
                    subject: "fix: three".to_string(),
                },
                FixCommit {
                    sha: "0404040".to_string(),
                    date: "1970-01-04".to_string(),
                    subject: "fix: four".to_string(),
                },
            ]
        );
        assert_eq!(card.counts.fix_commits, Count { total: 4, shown: 3 });
    }

    #[test]
    fn test_card_owners_need_two_authors() {
        let one = [
            commit(1, "Ann", "feat: a", DAY, &["src/core.rs"]),
            commit(2, "Ann", "feat: b", 2 * DAY, &["src/core.rs"]),
        ];
        let result = result_with(vec![metrics("src/core.rs", 2)]);
        let target = ["src/core.rs".to_string()];
        let card = &build_cards(&one, &result, &target, default_caps()).rows[0];
        assert!(card.owners.is_empty());
        assert_eq!(card.counts.owners, Count { total: 0, shown: 0 });

        let two = [
            commit(1, "Ann", "feat: a", DAY, &["src/core.rs"]),
            commit(2, "Bob", "feat: b", 2 * DAY, &["src/core.rs"]),
            commit(3, "Ann", "feat: c", 3 * DAY, &["src/core.rs"]),
            commit(4, "Cy", "feat: d", 4 * DAY, &["src/core.rs"]),
            commit(5, "Bob", "feat: e", 5 * DAY, &["src/core.rs"]),
            commit(6, "Ann", "feat: f", 6 * DAY, &["src/core.rs"]),
            commit(7, "Dee", "feat: g", 7 * DAY, &["src/core.rs"]),
        ];
        let result = result_with(vec![metrics("src/core.rs", 7)]);
        let card = &build_cards(&two, &result, &target, default_caps()).rows[0];
        let owners: Vec<(&str, usize)> = card
            .owners
            .iter()
            .map(|o| (o.name.as_str(), o.commits))
            .collect();
        assert_eq!(owners, [("Ann", 3), ("Bob", 2), ("Cy", 1)]);
        assert_eq!(card.counts.owners, Count { total: 4, shown: 3 });
    }

    #[test]
    fn test_card_sanitizes_subjects_names_and_partner_paths_once() {
        let commits = [
            commit(
                1,
                "Eve\u{202e}x",
                "fix: \u{1b}]0;t\rend",
                DAY,
                &["src/core.rs"],
            ),
            commit(2, "Ann", "feat: b", 2 * DAY, &["src/core.rs"]),
        ];
        let mut core = metrics("src/core.rs", 2);
        core.blast_radius = vec![partner("src/b\u{2066}c.rs", 1.0, 3)];
        let result = result_with(vec![core]);
        let card = &build_cards(
            &commits,
            &result,
            &["src/core.rs".to_string()],
            default_caps(),
        )
        .rows[0];

        assert_eq!(card.fix_commits[0].subject, "fix: \u{FFFD}]0;t\u{FFFD}end");
        assert_eq!(card.owners[1].name, "Eve\u{FFFD}x");
        assert_eq!(card.partners[0].path, "src/b\u{FFFD}c.rs");
    }

    #[test]
    fn test_card_of_a_file_not_in_the_window_has_no_lists() {
        let result = result_with(vec![metrics("src/core.rs", 1)]);
        let cards = build_cards(&[], &result, &["src/gone.rs".to_string()], default_caps());
        let zero = Count { total: 0, shown: 0 };
        assert_eq!(
            cards.rows,
            [Card {
                path: "src/gone.rs".to_string(),
                in_window: false,
                excluded: None,
                commits: 0,
                counts: CardCounts {
                    owners: zero,
                    partners: zero,
                    fix_commits: zero,
                },
                owners: Vec::new(),
                partners: Vec::new(),
                fix_commits: Vec::new(),
            }]
        );
    }

    #[test]
    fn test_cards_keep_argument_order_and_the_cap() {
        let targets: Vec<String> = (0..7).map(|i| format!("src/f{i}.rs")).collect();
        let result = result_with(Vec::new());
        let cards = build_cards(&[], &result, &targets, default_caps());
        let paths: Vec<&str> = cards.rows.iter().map(|c| c.path.as_str()).collect();
        assert_eq!(
            paths,
            [
                "src/f0.rs",
                "src/f1.rs",
                "src/f2.rs",
                "src/f3.rs",
                "src/f4.rs"
            ]
        );
        assert_eq!(cards.count(), Count { total: 7, shown: 5 });
    }
}
