//! Pure run-budget selection. The caller owns paths, I/O and the rayon pool.

use crate::output::{ELISION_HINT, RunBudget, run_trailer_line};
use crate::process::{line_segments, raw_line_cut_of};
use rayon::prelude::*;
use rskim_core::{
    ElidedSide, Language, TruncationCountSource, elision_marker_line, last_lines_window,
    truncate_with_count_source,
};
use std::borrow::Cow;
use std::sync::atomic::{AtomicBool, Ordering};

type Counter<'a> = dyn Fn(&str) -> Option<usize> + Sync + 'a;
/// Chosen default, not measured. The conservative 2N stop can reject a BPE join
/// that would fit. It cannot accept an over-budget join.
pub(crate) const RUN_SUM_STOP_FACTOR: usize = 2;
pub(crate) const MAX_DROP_RETRIES: usize = 3;
/// Cut rounds for one set of files: the plain shares, the shares less the
/// overrun, and the floors.
const MAX_CUT_ROUNDS: usize = 3;

/// Cuts count hidden view lines, not source lines. A worker pre-cut stores its
/// own final marker, including its newline and any cut-inside clause. The marker of
/// a cut `--last-lines` body is the first line of `kept`, and `marker` is empty. A fixed
/// body is all-or-nothing: pass 1 and the heatmap map use it. Borrowed
/// text always refers to the pass-1 result for this file.
#[derive(Clone, Debug)]
pub(crate) enum Body<'a> {
    Whole(Cow<'a, str>),
    PreCut {
        kept: String,
        marker: String,
        total_view_lines: usize,
        marked_count: usize,
    },
    Fixed(Cow<'a, str>),
}

/// The first lines of a view that a line bound cuts, and the count of all its
/// lines.
pub(crate) struct ViewHead {
    pub(crate) text: String,
    pub(crate) total: usize,
}

/// The last lines of a view, for a `--last-lines` body. A cut removes its first
/// lines, so the end that the reader asked for stays.
#[derive(Clone, Debug)]
pub(crate) struct ViewTail {
    pub(crate) text: String,
    /// The lines of the whole view.
    pub(crate) total: usize,
    /// The wording of the marker above `text`.
    side: ElidedSide,
}

impl ViewTail {
    /// The last `keep` lines of the whole view `text`, or fewer (see
    /// [`last_lines_window`]).
    pub(crate) fn of(text: String, language: Option<Language>, keep: usize) -> Self {
        let total = view_lines(&text, language).count();
        Self {
            text,
            total,
            side: ElidedSide::Above,
        }
        .last(language, keep)
    }

    pub(crate) fn last(&self, language: Option<Language>, keep: usize) -> Self {
        let lines = view_lines(&self.text, language).count();
        let (start, side) = match language {
            // The first line is inside a literal with no closer, so each later
            // line is too.
            Some(language) if self.side == ElidedSide::Above => {
                last_lines_window(&self.text, language, keep)
            }
            _ => (lines.saturating_sub(keep), self.side),
        };
        let above: usize = view_lines(&self.text, language)
            .take(start)
            .map(str::len)
            .sum();
        Self {
            text: self.text[above..].to_owned(),
            total: self.total,
            side,
        }
    }

    /// The marker, then the lines.
    pub(crate) fn shown(&self, language: Option<Language>) -> String {
        let above = self
            .total
            .saturating_sub(view_lines(&self.text, language).count());
        let marker = elision_marker_line(language, above, self.side, Some(ELISION_HINT));
        format!("{marker}\n{}", self.text)
    }

    /// The most last lines that `fits` accepts with their marker.
    /// `None` means that not one line fits.
    pub(crate) fn cut(
        &self,
        language: Option<Language>,
        fits: impl Fn(&str) -> bool,
    ) -> Option<Self> {
        let mut best = None;
        let mut low = 1;
        let mut high = view_lines(&self.text, language).count();
        // The range halves in each round.
        while low <= high {
            let keep = low + (high - low) / 2;
            let tail = self.last(language, keep);
            if fits(&tail.shown(language)) {
                best = Some(tail);
                low = keep + 1;
            } else {
                high = keep - 1;
            }
        }
        best
    }

    /// The marker for a cut that shows no line.
    pub(crate) fn marker_only(&self, language: Option<Language>) -> String {
        let raw = language.is_none();
        let marker = elision_marker_line(
            language,
            self.total,
            ElidedSide::Truncated,
            raw.then_some(ELISION_HINT),
        );
        let eol = if raw || self.text.ends_with('\n') {
            "\n"
        } else {
            ""
        };
        marker + eol
    }
}

/// The lines of a view with their line ends. Text with no language can end a line
/// with CR.
pub(crate) fn view_lines(text: &str, language: Option<Language>) -> impl Iterator<Item = &str> {
    let raw = language.is_none().then(|| line_segments(text));
    let code = language.is_some().then(|| text.split_inclusive('\n'));
    raw.into_iter().flatten().chain(code.into_iter().flatten())
}

/// One path-ordered file. `count` covers prefix plus body. `floor` is the lesser
/// of that count and prefix plus compact marker; fixed bodies use their full
/// count. Workers compute these costs before the pure planner runs.
pub(crate) struct Piece<'a> {
    pub(crate) prefix: String,
    pub(crate) body: Body<'a>,
    pub(crate) cut_language: Option<Language>,
    /// The text to cut in place of a `--max-lines` body. `None` cuts `body`.
    pub(crate) head: Option<ViewHead>,
    /// The lines to cut in place of a `--last-lines` body.
    pub(crate) tail: Option<ViewTail>,
    pub(crate) count: usize,
    pub(crate) floor: usize,
}

#[derive(Debug)]
pub(crate) struct PlannedBody {
    /// None keeps the original pass-1 text in its result.
    pub(crate) replacement: Option<String>,
    pub(crate) cut: bool,
}

#[derive(Debug)]
pub(crate) struct CutPlan {
    pub(crate) output: String,
    pub(crate) bodies: Vec<PlannedBody>,
    pub(crate) omitted: usize,
}

impl Piece<'_> {
    /// The text that a cut of the whole body `text` starts from, and the lines
    /// of the view that this text begins.
    pub(crate) fn cut_base<'t>(&'t self, text: &'t str) -> (&'t str, Option<usize>) {
        self.head
            .as_ref()
            .map_or((text, None), |head| (&head.text, Some(head.total)))
    }
}

impl Body<'_> {
    fn len(&self) -> usize {
        match self {
            Self::Whole(s) | Self::Fixed(s) => s.len(),
            Self::PreCut { kept, marker, .. } => kept.len().saturating_add(marker.len()),
        }
    }

    fn last_byte(&self) -> Option<u8> {
        match self {
            Self::Whole(s) | Self::Fixed(s) => s.as_bytes().last(),
            Self::PreCut { kept, marker, .. } => {
                marker.as_bytes().last().or_else(|| kept.as_bytes().last())
            }
        }
        .copied()
    }

    fn append_to(&self, output: &mut String) {
        match self {
            Self::Whole(s) | Self::Fixed(s) => output.push_str(s),
            Self::PreCut { kept, marker, .. } => {
                output.push_str(kept);
                output.push_str(marker);
            }
        }
    }

    fn whole(&self) -> PlannedBody {
        self.clone().into_planned()
    }

    pub(crate) fn into_planned(self) -> PlannedBody {
        let cut = matches!(self, Self::PreCut { .. });
        let replacement = match self {
            Self::Whole(Cow::Borrowed(_)) | Self::Fixed(Cow::Borrowed(_)) => None,
            Self::Whole(Cow::Owned(text)) | Self::Fixed(Cow::Owned(text)) => Some(text),
            Self::PreCut { kept, marker, .. } => Some(kept + &marker),
        };
        PlannedBody { replacement, cut }
    }
}

/// One fit rule for pass 1 and every rung. Bytes give a count-free upper bound.
/// Otherwise each piece must fit N, the saturating sum must fit 2N, and the
/// exact joined count must fit N. A missing count fails closed.
pub(crate) fn set_fits(
    pieces: &[Piece<'_>],
    budget: RunBudget,
    n: usize,
    count: &Counter<'_>,
) -> Option<String> {
    set_fits_with_trailer(pieces, budget, n, count, None)
        .ok()
        .flatten()
}

struct CountFailed;

fn set_fits_with_trailer(
    pieces: &[Piece<'_>],
    budget: RunBudget,
    n: usize,
    count: &Counter<'_>,
    trailer: Option<&str>,
) -> Result<Option<String>, CountFailed> {
    let (bytes, last_byte) = pieces.iter().fold((0usize, None), |(sum, last_byte), p| {
        let separator = piece_separator(last_byte, &p.prefix);
        let end = p
            .body
            .last_byte()
            .or_else(|| p.prefix.as_bytes().last().copied())
            .or_else(|| separator.as_bytes().last().copied())
            .or(last_byte);
        (
            sum.saturating_add(separator.len())
                .saturating_add(p.prefix.len())
                .saturating_add(p.body.len()),
            end,
        )
    });
    let (separator, trailer) = run_suffix(last_byte, budget, trailer);
    let bytes = bytes
        .saturating_add(separator.len())
        .saturating_add(trailer.len());
    if bytes > n {
        let sum = pieces
            .iter()
            .fold(0usize, |sum, p| sum.saturating_add(p.count));
        if pieces.iter().any(|p| p.count > n) || sum > n.saturating_mul(RUN_SUM_STOP_FACTOR) {
            return Ok(None);
        }
    }
    let mut output = String::with_capacity(bytes);
    for p in pieces {
        output.push_str(piece_separator(
            output.as_bytes().last().copied(),
            &p.prefix,
        ));
        output.push_str(&p.prefix);
        p.body.append_to(&mut output);
    }
    output.push_str(separator);
    output.push_str(trailer);
    Ok((bytes <= n || count(&output).ok_or(CountFailed)? <= n).then_some(output))
}

/// Keep the largest path prefix whose floors and reserved trailer fit. Floors
/// use saturating sums in one linear pass, not a binary search over BPE counts.
fn kept_prefix(pieces: &[Piece<'_>], n: usize, trailer_cost: usize) -> usize {
    let available = n.saturating_sub(trailer_cost);
    let mut sum = 0usize;
    let mut kept = 0usize;
    for p in pieces {
        let next = sum.saturating_add(p.floor);
        if next > available || trailer_cost > n {
            break;
        }
        sum = next;
        kept = kept.saturating_add(1);
    }
    kept
}

/// Reserve the widest decimal fields once. Token joins need not be monotone;
/// the final exact check, not this reservation, enforces the run bound.
fn trailer_cost(total: usize, count: &Counter<'_>) -> usize {
    run_trailer_line(0, total).map_or(0, |line| {
        count(&line.replacen("(0 of", &format!("({total} of"), 1)).unwrap_or(usize::MAX)
    })
}

/// Each cuttable body gets its marker floor first. A single sorted pass gives
/// small bodies their full demand and splits the rest at one max-min level.
fn shares(
    pieces: &[Piece<'_>],
    kept: usize,
    budget: RunBudget,
    n: usize,
    trailer: usize,
    count: &Counter<'_>,
) -> Option<Vec<(usize, usize)>> {
    let mut available = n.saturating_sub(trailer);
    let mut result = Vec::with_capacity(kept);
    let mut demands = Vec::with_capacity(kept);
    for (idx, p) in pieces[..kept].iter().enumerate() {
        let prefix = count(&p.prefix)?;
        available = available.saturating_sub(prefix);
        let boundary = body_boundary(pieces.get(idx + 1).map(|next| next.prefix.as_str()), budget);
        let join = boundary.map_or(0, |prefix| {
            piece_separator(p.body.last_byte(), prefix).len()
        });
        let real = match &p.body {
            Body::Whole(s) | Body::Fixed(s) => count(s)?,
            Body::PreCut { marked_count, .. } => *marked_count,
        }
        .saturating_add(join);
        let floor = if matches!(p.body, Body::Fixed(_)) {
            real
        } else {
            p.floor.saturating_sub(prefix).min(real)
        };
        available = available.saturating_sub(floor);
        result.push((floor, real));
        if !matches!(p.body, Body::Fixed(_)) {
            demands.push((real.saturating_sub(floor), idx));
        }
    }
    demands.sort_unstable();
    for (rank, &(demand, idx)) in demands.iter().enumerate() {
        let level = available / demands.len().saturating_sub(rank);
        if demand <= level {
            result[idx].0 = result[idx].1;
            available = available.saturating_sub(demand);
        } else {
            for &(_, pending) in &demands[rank..] {
                result[pending].0 = result[pending]
                    .0
                    .saturating_add(level)
                    .min(result[pending].1);
            }
            break;
        }
    }
    Some(result)
}

/// Core adds the final newline after its fit check. Raw cuts count it directly.
pub(crate) fn core_cut_share(budget: RunBudget, text: &str, share: usize) -> usize {
    share.saturating_sub(usize::from(
        matches!(budget, RunBudget::Chars(_)) && text.ends_with('\n'),
    ))
}

fn core_cut(
    text: &str,
    language: Language,
    share: usize,
    known: usize,
    count: &Counter<'_>,
    source: TruncationCountSource<'_>,
    budget: RunBudget,
) -> Option<String> {
    truncate_with_count_source(
        text,
        language,
        core_cut_share(budget, text, share),
        |s| count(s).unwrap_or(usize::MAX),
        Some(known),
        Some(ELISION_HINT),
        source,
    )
    .ok()
}

fn cut_piece(
    p: &Piece<'_>,
    share: usize,
    real: usize,
    count: &Counter<'_>,
    budget: RunBudget,
    boundary: Option<&str>,
) -> Option<PlannedBody> {
    let core_share = |text: &str| {
        share.saturating_sub(boundary.map_or(0, |prefix| {
            piece_separator(text.as_bytes().last().copied(), prefix).len()
        }))
    };
    let (text, known, total) = match &p.body {
        Body::Fixed(_) => return Some(p.body.whole()),
        Body::Whole(_) if real <= share => return Some(p.body.whole()),
        Body::PreCut { kept, .. } if real <= share || kept.is_empty() => {
            return Some(p.body.whole());
        }
        Body::Whole(s) => {
            let (text, total) = p.cut_base(s);
            (text, real, total)
        }
        Body::PreCut {
            kept,
            total_view_lines,
            marked_count,
            ..
        } => (kept.as_str(), *marked_count, Some(*total_view_lines)),
    };
    let language = p.cut_language;
    let output = if let Some(tail) = &p.tail {
        tail.cut(language, |candidate| {
            count(candidate).is_some_and(|cost| cost <= core_share(candidate))
        })
        .map_or_else(|| tail.marker_only(language), |tail| tail.shown(language))
    } else if let Some(language) = language {
        core_cut(
            text,
            language,
            core_share(text),
            known,
            count,
            total.map_or(
                TruncationCountSource::ViewLines,
                TruncationCountSource::SourceTotal,
            ),
            budget,
        )?
    } else {
        raw_line_cut_of(text, None, total, 0, |candidate| {
            count(candidate).is_some_and(|cost| cost <= share)
        })
    };
    Some(PlannedBody {
        replacement: Some(output),
        cut: true,
    })
}

/// A header already separates bodies. Without one, complete the previous line.
pub(crate) fn piece_separator(last_byte: Option<u8>, next_prefix: &str) -> &'static str {
    if next_prefix.is_empty() && last_byte.is_some_and(|byte| byte != b'\n') {
        "\n"
    } else {
        ""
    }
}

/// Only the default character budget terminates a run that has no trailer.
fn run_suffix(last_byte: Option<u8>, budget: RunBudget, trailer: Option<&str>) -> (&str, &str) {
    let separator = if trailer.is_some() || matches!(budget, RunBudget::Chars(_)) {
        piece_separator(last_byte, "")
    } else {
        ""
    };
    (separator, trailer.unwrap_or_default())
}

/// The next prefix controls the join cost. A character run also counts the
/// final line end. Token runs count only the separators between bodies.
pub(crate) fn body_boundary(next_prefix: Option<&str>, budget: RunBudget) -> Option<&str> {
    next_prefix.or_else(|| matches!(budget, RunBudget::Chars(_)).then_some(""))
}

fn join_plan<'a>(
    pieces: &[Piece<'_>],
    bodies: impl IntoIterator<Item = &'a PlannedBody>,
    budget: RunBudget,
    trailer: Option<&str>,
) -> String {
    let mut output = String::new();
    for (p, body) in pieces.iter().zip(bodies) {
        output.push_str(piece_separator(
            output.as_bytes().last().copied(),
            &p.prefix,
        ));
        output.push_str(&p.prefix);
        if let Some(text) = &body.replacement {
            output.push_str(text);
        } else {
            p.body.append_to(&mut output);
        }
    }
    let (separator, trailer) = run_suffix(output.as_bytes().last().copied(), budget, trailer);
    output.push_str(separator);
    output.push_str(trailer);
    output
}

/// The cutter places its marker after the retained lines. Raw cuts can end a
/// retained line with CR instead of LF.
pub(crate) fn cut_content(text: &str, raw: bool) -> &str {
    let without_final_lf = text.strip_suffix('\n').unwrap_or(text);
    let end = if raw {
        without_final_lf.rfind(['\n', '\r'])
    } else {
        without_final_lf.rfind('\n')
    };
    end.map_or("", |end| &text[..=end])
}

fn char_body_cost(text: &str, boundary: &str, count: &Counter<'_>) -> Option<usize> {
    Some(
        count(text)?
            .saturating_add(piece_separator(text.as_bytes().last().copied(), boundary).len()),
    )
}

/// Price the next line with its full marker, not the shorter marker-only form.
/// This is a share estimate. The cutter still decides the safe prefix.
fn next_line_share(
    p: &Piece<'_>,
    kept: &str,
    real: usize,
    boundary: &str,
    count: &Counter<'_>,
) -> Option<usize> {
    let (source, total) = match &p.body {
        Body::Whole(text) => (text.as_ref(), None),
        Body::PreCut {
            kept,
            total_view_lines,
            ..
        } => (kept.as_str(), Some(*total_view_lines)),
        Body::Fixed(_) => return None,
    };
    let (next, omitted, eol) = if p.cut_language.is_none() {
        let mut rest = line_segments(source).skip(line_segments(kept).count());
        (count(rest.next()?)?, rest.count(), 1)
    } else {
        let shown = kept.lines().count();
        let mut rest = source.lines().skip(shown);
        let next = count(rest.next()?)?.saturating_add(1);
        let omitted = total.map_or_else(|| rest.count(), |total| total.saturating_sub(shown + 1));
        let eol = usize::from(source.ends_with('\n') || boundary.is_empty());
        (next, omitted, eol)
    };
    if omitted == 0 {
        return Some(real);
    }
    let marker = elision_marker_line(
        p.cut_language,
        omitted,
        ElidedSide::Truncated,
        Some(ELISION_HINT),
    );
    let cost = count(kept)?
        .saturating_add(next)
        .saturating_add(count(&marker)?)
        .saturating_add(eol);
    Some(cost.min(real))
}

/// A speculative re-cut must expose more content. A failed count leaves the
/// prior body in place even if the cutter could fall back to a compact marker.
fn grow_piece(
    p: &Piece<'_>,
    kept: &str,
    share: usize,
    real: usize,
    count: &Counter<'_>,
    budget: RunBudget,
    boundary: &str,
) -> Option<PlannedBody> {
    let failed = AtomicBool::new(false);
    let checked_count = |text: &str| {
        let cost = count(text);
        if cost.is_none() {
            failed.store(true, Ordering::Relaxed);
        }
        cost
    };
    let body = cut_piece(p, share, real, &checked_count, budget, Some(boundary))?;
    let text = match (body.replacement.as_deref(), &p.body) {
        (Some(text), _) => text,
        (None, Body::Whole(text)) => text.as_ref(),
        _ => return None,
    };
    let content = if body.cut {
        cut_content(text, p.cut_language.is_none())
    } else {
        text
    };
    if failed.load(Ordering::Relaxed)
        || content.len() <= kept.len()
        || char_body_cost(text, boundary, count)? > share
    {
        return None;
    }
    Some(body)
}

/// Share slack first by next-line need, then by remaining demand. Each round
/// prices and re-cuts at most one candidate per kept file. Only the serial
/// grants decide priority; worker order has no effect on the result.
fn fill_char_slack(
    pieces: &[Piece<'_>],
    bodies: &mut [PlannedBody],
    shares: &[(usize, usize)],
    n: usize,
    count: &Counter<'_>,
    trailer: Option<&str>,
) {
    let budget = RunBudget::Chars(n);
    let Some(mut used) = count(&join_plan(pieces, &*bodies, budget, trailer)) else {
        return;
    };
    let boundary = |idx: usize| pieces.get(idx + 1).map_or("", |p| p.prefix.as_str());
    for fill_rest in [false, true] {
        let mut slack = n.saturating_sub(used);
        if slack == 0 {
            break;
        }
        let needs: Vec<_> = pieces
            .par_iter()
            .zip(&*bodies)
            .zip(shares)
            .enumerate()
            .map(|(idx, ((p, body), &(_, real)))| {
                let text = body.replacement.as_deref().filter(|_| body.cut)?;
                let kept = cut_content(text, p.cut_language.is_none());
                let used = char_body_cost(text, boundary(idx), count)?;
                let next = next_line_share(p, kept, real, boundary(idx), count)?;
                Some((kept, used, next, real))
            })
            .collect();
        let grants: Vec<_> = needs
            .into_iter()
            .map(|need| {
                let (kept, used, next, real) = need?;
                if next > used.saturating_add(slack) {
                    return None;
                }
                let target = if fill_rest { real } else { next };
                let extra = target.saturating_sub(used).min(slack);
                slack -= extra;
                Some((kept, used.saturating_add(extra), real))
            })
            .collect();
        let proposals: Vec<_> = pieces
            .par_iter()
            .zip(grants)
            .enumerate()
            .map(|(idx, (p, grant))| {
                let (kept, share, real) = grant?;
                grow_piece(p, kept, share, real, count, budget, boundary(idx))
            })
            .collect();
        if proposals.iter().all(Option::is_none) {
            continue;
        }
        let candidate = bodies
            .iter()
            .zip(&proposals)
            .map(|(old, new)| new.as_ref().unwrap_or(old));
        if let Some(cost) =
            count(&join_plan(pieces, candidate, budget, trailer)).filter(|&cost| cost <= n)
        {
            used = cost;
            for (body, proposal) in bodies.iter_mut().zip(proposals) {
                if let Some(proposal) = proposal {
                    *body = proposal;
                }
            }
        }
    }
}

pub(crate) fn plan_cut(pieces: &[Piece<'_>], n: usize, count: &Counter<'_>) -> CutPlan {
    plan_cut_with_trailer(
        pieces,
        RunBudget::Tokens(n),
        count,
        run_trailer_line,
        || trailer_cost(pieces.len(), count),
    )
}

pub(crate) fn plan_char_cut(pieces: &[Piece<'_>], n: usize, count: &Counter<'_>) -> CutPlan {
    plan_cut_with_trailer(pieces, RunBudget::Chars(n), count, run_trailer_line, || {
        trailer_cost(pieces.len(), count)
    })
}

/// Cut the bodies that are over their shares, in the caller's rayon pool.
/// Character runs can reuse slack in two rounds: one more line per cut file,
/// then fill in path order. Keep the prior body if a re-cut fails or the exact
/// join does not fit. `None` means that a count failed.
fn cut_prefix(
    pieces: &[Piece<'_>],
    shares: &[(usize, usize)],
    budget: RunBudget,
    count: &Counter<'_>,
    trailer: Option<&str>,
) -> Option<Vec<PlannedBody>> {
    let kept = shares.len();
    let mut bodies: Vec<_> = pieces[..kept]
        .par_iter()
        .zip(shares)
        .enumerate()
        .map(|(idx, (p, &(share, real)))| {
            let boundary =
                body_boundary(pieces.get(idx + 1).map(|next| next.prefix.as_str()), budget);
            cut_piece(p, share, real, count, budget, boundary)
        })
        .collect::<Option<_>>()?;
    if let RunBudget::Chars(n) = budget {
        fill_char_slack(&pieces[..kept], &mut bodies, shares, n, count, trailer);
    }
    Some(bodies)
}

/// Cut the first `kept` bodies so that the joined count is at most N.
///
/// Token joins are not additive, so a cut can be over N. The second round adds
/// the overrun to `reserve`. The last round gives each body its floor only, so
/// its count does not depend on N, and a larger N can not lose a file here
/// (#760). `None` means that the last round is over N too.
fn cut_to_fit(
    pieces: &[Piece<'_>],
    kept: usize,
    budget: RunBudget,
    mut reserve: usize,
    count: &Counter<'_>,
    trailer: Option<&str>,
) -> Result<Option<CutPlan>, CountFailed> {
    let (RunBudget::Tokens(n) | RunBudget::Chars(n)) = budget;
    let mut tried = None;
    for round in 1..=MAX_CUT_ROUNDS {
        let shares = shares(pieces, kept, budget, n, reserve, count).ok_or(CountFailed)?;
        if tried.as_ref() == Some(&shares) {
            reserve = usize::MAX;
            continue;
        }
        let bodies = cut_prefix(pieces, &shares, budget, count, trailer).ok_or(CountFailed)?;
        let output = join_plan(pieces, &bodies, budget, trailer);
        let cost = count(&output).ok_or(CountFailed)?;
        if cost <= n {
            return Ok(Some(CutPlan {
                output,
                omitted: pieces.len().saturating_sub(kept),
                bodies,
            }));
        }
        reserve = if round == 1 {
            reserve.saturating_add(cost - n)
        } else {
            usize::MAX
        };
        tried = Some(shares);
    }
    Ok(None)
}

/// Keep the longest path prefix whose floors fit, and cut its bodies.
/// If the cut bodies do not fit, drop at most three last files. Only the
/// trailer-only result can exceed a tiny N. Returned bodies match the accepted
/// string.
///
/// `trailer_line` receives the kept and total piece counts. It returns a line
/// with a final newline, or `None`. The counts can include a header piece.
/// `reserve` gives the budget cost of the widest possible trailer, without
/// the join newline. Return `usize::MAX` if its count fails. A full fit does
/// not need this reservation, so the planner asks for it only on a miss.
#[must_use]
pub(crate) fn plan_cut_with_trailer(
    pieces: &[Piece<'_>],
    budget: RunBudget,
    count: &Counter<'_>,
    trailer_line: impl Fn(usize, usize) -> Option<String>,
    reserve: impl FnOnce() -> usize,
) -> CutPlan {
    let (n, trailer_join) = match budget {
        RunBudget::Tokens(n) => (n, 0),
        RunBudget::Chars(n) => (n, 1),
    };
    let total = pieces.len();
    let trailer_only = || CutPlan {
        output: trailer_line(0, total).unwrap_or_default(),
        bodies: Vec::new(),
        omitted: total,
    };
    let full_trailer = trailer_line(total, total);
    match set_fits_with_trailer(pieces, budget, n, count, full_trailer.as_deref()) {
        Ok(Some(output)) => {
            return CutPlan {
                output,
                bodies: pieces.iter().map(|p| p.body.whole()).collect(),
                omitted: 0,
            };
        }
        Ok(None) => {}
        Err(CountFailed) => return trailer_only(),
    }
    // If all floors fit and the full set has no trailer, try it without the
    // reserve: a trailer that is not printed must not cost a file.
    if full_trailer.is_none() && kept_prefix(pieces, n, 0) == total {
        match cut_to_fit(pieces, total, budget, 0, count, None) {
            Ok(Some(plan)) => return plan,
            Ok(None) => {}
            Err(CountFailed) => return trailer_only(),
        }
    }
    let trailer = reserve().saturating_add(trailer_join);
    let most = kept_prefix(pieces, n, trailer);
    let least = most.saturating_sub(MAX_DROP_RETRIES).max(1);
    for kept in (least..=most).rev() {
        let kept_trailer = trailer_line(kept, total);
        match cut_to_fit(
            pieces,
            kept,
            budget,
            trailer,
            count,
            kept_trailer.as_deref(),
        ) {
            Ok(Some(plan)) => return plan,
            Ok(None) => {}
            Err(CountFailed) => break,
        }
    }
    trailer_only()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::{ELISION_HINT, run_trailer_line};
    use rskim_core::{ElidedSide, elision_marker_line};
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn bytes(s: &str) -> Option<usize> {
        Some(s.len())
    }

    fn piece<'a>(prefix: &str, body: Body<'a>) -> Piece<'a> {
        let output = match &body {
            Body::Whole(s) | Body::Fixed(s) => s.to_string(),
            Body::PreCut { kept, marker, .. } => format!("{kept}{marker}"),
        };
        let floor = match &body {
            Body::Fixed(_) => prefix.len().saturating_add(output.len()),
            _ => {
                let marker = elision_marker_line(
                    Some(Language::Rust),
                    output.lines().count(),
                    ElidedSide::Truncated,
                    None,
                );
                prefix
                    .len()
                    .saturating_add(marker.len().saturating_add(1))
                    .min(prefix.len().saturating_add(output.len()))
            }
        };
        Piece {
            prefix: prefix.to_owned(),
            body,
            cut_language: Some(Language::Rust),
            head: None,
            tail: None,
            count: prefix.len().saturating_add(output.len()),
            floor,
        }
    }

    fn whole(text: &str) -> Piece<'static> {
        piece("", Body::Whole(text.to_owned().into()))
    }

    #[test]
    fn a_tail_cut_does_not_begin_inside_a_literal() {
        let view = "let a = 1;\nlet s = \"one\ntwo\nthree\";\nlet b = 2;\nlet c = 3;\n";
        let language = Some(Language::Rust);
        let tail = ViewTail::of(view.to_owned(), language, 5);
        assert_eq!(tail.text, &view["let a = 1;\n".len()..]);
        let lines = |n: usize| move |s: &str| s.lines().count() <= n;
        // Three lines and the marker would begin at `three";`.
        let cut = tail.cut(language, lines(4)).unwrap().shown(language);
        assert!(cut.contains("(4 lines above)"), "{cut}");
        assert!(cut.ends_with("\nlet b = 2;\nlet c = 3;\n"), "{cut}");
        assert_eq!(cut.lines().count(), 3, "{cut}");
        assert!(tail.cut(language, |_| false).is_none());
        assert!(tail.marker_only(language).contains("(6 lines truncated)"));
    }

    #[test]
    fn a_tail_cut_inside_an_open_literal_says_so_each_time() {
        let view = format!("let s = \"\n{}", "text\n".repeat(20));
        let language = Some(Language::Rust);
        let tail = ViewTail::of(view, language, 9);
        for keep in [9, 4, 1] {
            let shown = tail.last(language, keep).shown(language);
            let above = format!("({} lines above; cut inside a string literal)", 21 - keep);
            assert!(shown.contains(&above), "{shown}");
        }
    }

    fn many_lines(n: usize) -> String {
        (0..n).map(|i| format!("let x{i} = {i};\n")).collect()
    }

    fn fill_pieces() -> [Piece<'static>; 3] {
        ["fn a();\n", "fn b();\n", "fn c();\n"].map(|line| whole(&line.repeat(20)))
    }

    fn fill_cut(line: &str, kept: usize) -> String {
        let marker = elision_marker_line(
            Some(Language::Rust),
            20 - kept,
            ElidedSide::Truncated,
            (kept > 0).then_some(ELISION_HINT),
        );
        format!("{}{marker}\n", line.repeat(kept))
    }

    #[test]
    fn char_cut_gives_each_file_one_line_before_it_fills_in_path_order() {
        let expected =
            fill_cut("fn a();\n", 5) + &fill_cut("fn b();\n", 1) + &fill_cut("fn c();\n", 0);
        let plan = plan_char_cut(&fill_pieces(), expected.len(), &bytes);
        assert_eq!(plan.output, expected);
    }

    #[test]
    fn char_cut_keeps_the_first_body_if_its_recut_count_fails() {
        let count = |s: &str| {
            (!(s.starts_with("fn a();\nfn a();\n") && s.contains("lines truncated")))
                .then_some(s.len())
        };
        let limit = fill_cut("fn a();\n", 5).len()
            + fill_cut("fn b();\n", 1).len()
            + fill_cut("fn c();\n", 0).len();
        let plan = plan_char_cut(&fill_pieces(), limit, &count);
        assert!(plan.output.starts_with(&fill_cut("fn a();\n", 0)));
        assert!(plan.output.contains("fn b();\n"));
        assert!(plan.output.len() <= limit);
    }

    #[test]
    fn char_cut_keeps_the_first_join_after_two_failed_redistributions() {
        let rejected = AtomicUsize::new(0);
        let count = |s: &str| {
            if s.starts_with("fn a();\n") && s.matches("lines truncated").count() == 3 {
                rejected.fetch_add(1, Ordering::Relaxed);
                return None;
            }
            bytes(s)
        };
        let limit = fill_cut("fn a();\n", 5).len()
            + fill_cut("fn b();\n", 1).len()
            + fill_cut("fn c();\n", 0).len();
        let plan = plan_char_cut(&fill_pieces(), limit, &count);
        assert_eq!(plan.output, fill_cut("", 0).repeat(3));
        assert_eq!(rejected.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn char_core_cut_fits_the_final_newline_at_the_exact_share() {
        let chars = |s: &str| Some(s.chars().count());
        let first = "// A résumé with enough characters for this test to reach the core cut";
        let marker = elision_marker_line(
            Some(Language::Rust),
            1,
            ElidedSide::Truncated,
            Some(ELISION_HINT),
        );
        for ending in ["", "\n"] {
            let input = whole(&format!("{first}\n// {}{ending}", "é".repeat(200)));
            let expected = format!("{first}\n{marker}\n");
            let share = expected.chars().count();
            let plan = plan_char_cut(&[input], share, &chars);
            assert_eq!(plan.output, expected);
            assert!(plan.bodies[0].cut);
        }
        let input = whole(&format!("{first}\n// {}\n", "é".repeat(200)));
        let share = format!("{first}\n{marker}").chars().count();
        let plan = plan_char_cut(&[input], share, &chars);
        assert_eq!(plan.omitted, 0);
        assert_eq!(plan.output, "// ... (2 lines truncated)\n");
    }

    #[test]
    fn char_raw_cut_uses_the_full_share_and_keeps_the_following_file() {
        let chars = |s: &str| Some(s.chars().count());
        let first = "A line with enough characters to reach the raw cut: élan";
        let mut raw = whole(&format!("{first}\n{}\nlast", "é".repeat(200)));
        raw.cut_language = None;
        let marker = elision_marker_line(None, 2, ElidedSide::Truncated, Some(ELISION_HINT));
        let expected = format!("{first}\n{marker}\nfn f();\n");
        let plan = plan_char_cut(&[raw, whole("fn f();\n")], expected.chars().count(), &chars);
        assert_eq!(plan.output, expected);
        assert!(plan.bodies[0].cut);
        assert!(!plan.bodies[1].cut);
    }

    #[test]
    fn char_cut_keeps_every_file_when_the_cut_bodies_fit_without_a_trailer() {
        let chars = |s: &str| Some(s.chars().count());
        let short = "fn small();\n";
        let marker = "// ... (2 lines truncated)\n";
        let input = [whole(&format!("{}\nlast\n", "x".repeat(200))), whole(short)];
        let expected = format!("{marker}{short}");
        let plan = plan_char_cut(&input, expected.chars().count(), &chars);
        assert_eq!(plan.output, expected);
        assert_eq!(plan.omitted, 0);
    }

    #[test]
    fn char_cut_reserves_the_join_newline_before_the_trailer() {
        let chars = |s: &str| Some(s.chars().count());
        let first = "// first";
        let marker = elision_marker_line(
            Some(Language::Rust),
            1,
            ElidedSide::Truncated,
            Some(ELISION_HINT),
        );
        let trailer = run_trailer_line(1, 2).unwrap();
        let input = [
            whole(&format!("{first}\n// {}", "x".repeat(200))),
            piece("", Body::Fixed("x".repeat(200).into())),
        ];
        let budget = format!("{first}\n{marker}{trailer}").chars().count();
        let plan = plan_char_cut(&input, budget, &chars);
        assert_eq!(
            plan.output,
            format!("// ... (2 lines truncated)\n{trailer}")
        );
    }

    #[test]
    fn failed_counter_returns_only_the_trailer() {
        let calls = AtomicUsize::new(0);
        let count = |_: &str| {
            calls.fetch_add(1, Ordering::Relaxed);
            None
        };
        let plan = plan_cut(&[whole(&many_lines(100))], 100, &count);
        assert_eq!(plan.output, run_trailer_line(0, 1).unwrap());
        assert!(plan.bodies.is_empty());
        assert_eq!(plan.omitted, 1);
        assert!(calls.load(Ordering::Relaxed) <= 1 + MAX_DROP_RETRIES + 2);
    }

    #[test]
    fn joined_overcounts_stop_after_three_drops() {
        let joined_sizes = std::sync::Mutex::new(Vec::new());
        let count = |s: &str| {
            if s.starts_with("HEADER\n") && s != "HEADER\n" {
                joined_sizes
                    .lock()
                    .unwrap()
                    .push(s.matches("HEADER\n").count());
                Some(1001)
            } else {
                bytes(s)
            }
        };
        let pieces: Vec<_> = (0..8)
            .map(|_| piece("HEADER\n", Body::Whole(many_lines(200).into())))
            .collect();
        let plan = plan_cut(&pieces, 1000, &count);
        assert_eq!(plan.output, run_trailer_line(0, 8).unwrap());
        // The full set without a trailer reserve, then with it, then the drops.
        // Each set gets every cut round that changes a share.
        let mut sizes = joined_sizes.into_inner().unwrap();
        assert!(sizes.len() <= (2 + MAX_DROP_RETRIES) * MAX_CUT_ROUNDS);
        sizes.dedup();
        assert_eq!(sizes, [8, 7, 6, 5]);
        assert_eq!(plan.omitted, 8);
    }

    #[test]
    fn a_joined_overcount_cuts_again_before_it_drops_a_file() {
        // Each joined run costs three more than the sum of its parts.
        let count = |s: &str| {
            let joined = s.contains("shown)") && s.starts_with("HEADER\n");
            Some(s.len() + if joined { 3 } else { 0 })
        };
        let pieces: Vec<_> = (0..3)
            .map(|_| piece("HEADER\n", Body::Whole(many_lines(200).into())))
            .chain([piece("HEADER\n", Body::Fixed("x".repeat(5000).into()))])
            .collect();
        let shown = |n| {
            let plan = plan_cut(&pieces, n, &count);
            assert!(plan.bodies.is_empty() || count(&plan.output).unwrap() <= n);
            plan.bodies.len()
        };
        let mut last = 0;
        for n in 1..1500 {
            let now = shown(n);
            assert!(now >= last, "{last} files, then {now} at {n}");
            last = now;
        }
        assert_eq!(last, 3);
    }

    #[test]
    fn headers_over_budget_return_the_trailer_without_underflow() {
        let pieces = [piece(&"H".repeat(200), Body::Fixed("x".into()))];
        let plan = plan_cut(&pieces, 1, &bytes);
        assert_eq!(plan.output, run_trailer_line(0, 1).unwrap());
        assert_eq!(plan.omitted, 1);
    }

    #[test]
    fn byte_fit_never_calls_the_counter() {
        let pieces = [whole("abc"), whole("def")];
        assert_eq!(
            set_fits(&pieces, RunBudget::Tokens(7), 7, &|_| panic!(
                "byte fit needs no count"
            )),
            Some("abc\ndef".to_owned())
        );
    }

    #[test]
    fn caller_trailer_and_join_newline_share_the_byte_bound() {
        let pieces = [piece("", Body::Fixed("abc".into()))];
        let trailer = |_, _| Some("end\n".to_owned());
        for n in [3, 7] {
            let plan = plan_cut_with_trailer(&pieces, RunBudget::Tokens(n), &bytes, trailer, || 4);
            assert_eq!(plan.output, "end\n");
            assert!(plan.bodies.is_empty());
        }
        let plan = plan_cut_with_trailer(
            &pieces,
            RunBudget::Tokens(8),
            &|_| panic!("byte fit needs no count"),
            trailer,
            || 4,
        );
        assert_eq!(plan.output, "abc\nend\n");
        assert_eq!(plan.omitted, 0);
    }

    #[test]
    fn caller_trailer_does_not_require_another_count_if_the_first_count_fails() {
        let mut header = piece("", Body::Fixed("header\nrow\n".into()));
        header.count = 2;
        header.floor = 2;
        let calls = AtomicUsize::new(0);
        let count = |_: &str| (calls.fetch_add(1, Ordering::Relaxed) > 0).then_some(2);
        let trailer = |shown, total| (shown < total).then(|| format!("{shown}/{total}\n"));
        let plan = plan_cut_with_trailer(&[header], RunBudget::Tokens(10), &count, trailer, || 4);
        assert_eq!(plan.output, "0/1\n");
        assert!(plan.bodies.is_empty());
        assert_eq!(plan.omitted, 1);
    }

    #[test]
    fn failed_cut_count_returns_the_caller_trailer_without_a_drop() {
        let pieces = [
            piece("", Body::Fixed("a\n".into())),
            piece("", Body::Fixed("b\n".into())),
            piece("", Body::Fixed("too large\n".into())),
        ];
        let trailer = |shown, total| Some(format!("{shown}/{total}\n"));
        for missing in ["b\n", "a\nb\n2/3\n"] {
            let count = |s: &str| (s != missing).then_some(s.len());
            let plan = plan_cut_with_trailer(&pieces, RunBudget::Tokens(8), &count, trailer, || 4);
            assert_eq!(plan.output, "0/3\n", "missing count for {missing:?}");
            assert_eq!(plan.omitted, 3);
        }
    }

    #[test]
    fn widest_caller_trailer_is_reserved_before_selecting_the_prefix() {
        let pieces = [
            piece("", Body::Fixed("a\n".into())),
            piece("", Body::Fixed("b\n".into())),
        ];
        let trailer = |shown, _| Some(if shown == 0 { "none!!\n" } else { "some\n" }.to_owned());
        let plan = plan_cut_with_trailer(&pieces, RunBudget::Tokens(8), &bytes, trailer, || 7);
        assert_eq!(plan.output, "none!!\n");
        assert_eq!(plan.omitted, 2);
    }

    #[test]
    fn caller_trailer_uses_the_kept_prefix_for_at_most_three_drops() {
        let mut pieces = std::array::from_fn::<_, 6, _>(|_| piece("", Body::Fixed("a\n".into())));
        pieces[5] = piece("", Body::Fixed("too large for this budget\n".into()));
        let tried = std::sync::Mutex::new(Vec::new());
        let count = |s: &str| {
            if s.contains('/') {
                tried.lock().unwrap().push(s.to_owned());
                Some(15)
            } else {
                bytes(s)
            }
        };
        let trailer = |shown, total| Some(format!("{shown}/{total}\n"));
        let plan = plan_cut_with_trailer(&pieces, RunBudget::Tokens(14), &count, trailer, || 4);
        assert_eq!(
            *tried.lock().unwrap(),
            [
                "a\na\na\na\na\n5/6\n",
                "a\na\na\na\n4/6\n",
                "a\na\na\n3/6\n",
                "a\na\n2/6\n",
            ]
        );
        assert_eq!(plan.output, "0/6\n");
        assert_eq!(plan.omitted, 6);
    }

    #[test]
    fn linear_prefix_is_largest_and_sums_do_not_wrap() {
        let mut pieces = [whole("a"), whole("b"), whole("c")];
        for (p, floor) in pieces.iter_mut().zip([20, 30, 50]) {
            p.floor = floor;
        }
        assert_eq!(kept_prefix(&pieces, 100, 10), 2);
        pieces[0].floor = usize::MAX - 2;
        pieces[1].floor = 3;
        assert_eq!(kept_prefix(&pieces, usize::MAX - 1, 0), 1);
        pieces[0].floor = 0;
        assert_eq!(kept_prefix(&pieces, 0, 1), 0);
    }

    #[test]
    fn none_counter_adapter_leaves_only_an_exact_marker() {
        let output = core_cut(
            "a\nb\nc\n",
            Language::Rust,
            100,
            usize::MAX,
            &|_| None,
            TruncationCountSource::ViewLines,
            RunBudget::Tokens(100),
        )
        .unwrap();
        assert_eq!(
            output,
            format!(
                "{}\n",
                elision_marker_line(Some(Language::Rust), 3, ElidedSide::Truncated, None)
            )
        );
    }

    fn precut(kept: String, total: usize) -> Body<'static> {
        let marker = format!(
            "{}\n",
            elision_marker_line(
                Some(Language::Rust),
                total.saturating_sub(kept.lines().count()),
                ElidedSide::Truncated,
                Some(ELISION_HINT)
            )
        );
        let marked_count = kept.len().saturating_add(marker.len());
        Body::PreCut {
            kept,
            marker,
            total_view_lines: total,
            marked_count,
        }
    }

    fn assert_one_exact_marker(plan: &CutPlan, total: usize, n: usize) {
        assert_eq!(plan.bodies.len(), 1);
        assert!(plan.bodies[0].cut);
        let lines: Vec<_> = plan.bodies[0]
            .replacement
            .as_deref()
            .unwrap()
            .lines()
            .collect();
        let kept = lines.len() - 1;
        assert_eq!(
            lines.last().copied(),
            Some(
                elision_marker_line(
                    Some(Language::Rust),
                    total - kept,
                    ElidedSide::Truncated,
                    Some(ELISION_HINT)
                )
                .as_str()
            )
        );
        assert_eq!(plan.output.matches("lines truncated").count(), 1);
        assert!(plan.output.len() <= n);
    }

    #[test]
    fn precut_recuts_in_total_view_line_space_with_one_marker() {
        let plan = plan_cut(&[piece("", precut(many_lines(100), 500))], 250, &bytes);
        assert_one_exact_marker(&plan, 500, 250);
    }

    #[test]
    fn precut_recounts_the_marker_even_when_kept_lines_fit() {
        let kept = many_lines(10);
        let n = kept.len() + 1;
        let body = precut(kept.clone(), 1000);
        let plan = plan_cut(&[piece("", body)], n, &bytes);
        assert_one_exact_marker(&plan, 1000, n);
        assert!(
            plan.bodies[0]
                .replacement
                .as_deref()
                .unwrap()
                .lines()
                .count()
                - 1
                < kept.lines().count()
        );
    }

    #[test]
    fn trailer_starts_on_its_own_line_after_a_fixed_body() {
        let pieces = [
            piece("", Body::Fixed("small".into())),
            piece("", Body::Fixed("x".repeat(500).into())),
        ];
        let n = 5 + run_trailer_line(0, 2).unwrap().len() + 1;
        let plan = plan_cut(&pieces, n, &bytes);
        assert_eq!(
            plan.output,
            format!("small\n{}", run_trailer_line(1, 2).unwrap())
        );
        assert_eq!(plan.omitted, 1);
        assert!(!plan.bodies[0].cut);
    }

    #[test]
    fn max_min_shares_keep_small_later_files_whole() {
        let pieces = [whole(&many_lines(500)), whole("small\n"), whole("tiny\n")];
        let plan = plan_cut(&pieces, 400, &bytes);
        assert_eq!(plan.bodies.len(), 3);
        assert_eq!(plan.omitted, 0);
        assert!(plan.bodies[0].cut);
        assert_eq!(plan.bodies[1].replacement.as_deref().unwrap(), "small\n");
        assert_eq!(plan.bodies[2].replacement.as_deref().unwrap(), "tiny\n");
        assert!(plan.output.len() <= 400);
    }

    #[test]
    fn one_fit_rule_rejects_each_independent_stop_condition() {
        let calls = AtomicUsize::new(0);
        let count = |_: &str| {
            calls.fetch_add(1, Ordering::Relaxed);
            Some(11)
        };
        let mut pieces = [
            whole(&"a".repeat(100)),
            whole(&"b".repeat(100)),
            whole(&"c".repeat(100)),
        ];
        for p in &mut pieces {
            p.count = 10;
        }
        assert_eq!(set_fits(&pieces, RunBudget::Tokens(10), 10, &count), None); // sum over 2N
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        pieces[0].count = 11;
        assert_eq!(
            set_fits(&pieces[..1], RunBudget::Tokens(10), 10, &count),
            None
        ); // one piece over N
        assert_eq!(calls.load(Ordering::Relaxed), 0);
        pieces[0].count = 10;
        assert_eq!(
            set_fits(&pieces[..1], RunBudget::Tokens(10), 10, &count),
            None
        ); // exact join over N
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert_eq!(
            set_fits(&pieces[..1], RunBudget::Tokens(10), 10, &|_| Some(10)),
            Some("a".repeat(100))
        );
        assert_eq!(RUN_SUM_STOP_FACTOR, 2);
    }

    #[test]
    fn whole_set_fit_does_not_reserve_an_unneeded_trailer() {
        let pieces = [whole("abc"), whole("def")];
        let plan = plan_cut(&pieces, 7, &bytes);
        assert_eq!(plan.output, "abc\ndef");
        assert_eq!(plan.bodies.len(), 2);
        assert_eq!(plan.omitted, 0);
        assert!(run_trailer_line(0, 2).unwrap().len() > 7);
    }

    #[test]
    fn precut_within_its_share_keeps_the_worker_marker_verbatim() {
        let marker = "// ... (10 lines truncated; cut inside multiline literal)\n";
        let body = Body::PreCut {
            kept: "fn a() {}\n".into(),
            marker: marker.into(),
            total_view_lines: 11,
            marked_count: 68,
        };
        let first = piece("", body);
        let expected = format!("fn a() {{}}\n{marker}");
        assert_eq!(expected.len(), 68);
        let plan = plan_cut(&[first, whole(&many_lines(500))], 500, &bytes);
        assert_eq!(plan.bodies.len(), 2);
        assert_eq!(plan.bodies[0].replacement.as_deref().unwrap(), expected);
        assert!(plan.bodies[0].cut);
    }

    #[test]
    fn marker_only_precut_never_loses_its_disclosure() {
        let marker = format!(
            "// ... ({} lines truncated; cut inside multiline literal)\n",
            usize::MAX
        );
        let n = 200;
        let body = Body::PreCut {
            kept: String::new(),
            marked_count: marker.len(),
            marker: marker.clone(),
            total_view_lines: usize::MAX,
        };
        let plan = plan_cut(
            &[
                piece("", body),
                whole(&many_lines(500)),
                whole(&many_lines(500)),
            ],
            n,
            &bytes,
        );
        assert!(!plan.bodies.is_empty());
        assert_eq!(plan.bodies[0].replacement.as_deref().unwrap(), marker);
        assert!(plan.output.len() <= n);
    }

    #[test]
    fn caller_pool_size_does_not_change_the_plan() {
        let pieces = [whole(&many_lines(100)), whole(&many_lines(50))];
        let run = |jobs| {
            rayon::ThreadPoolBuilder::new()
                .num_threads(jobs)
                .build()
                .unwrap()
                .install(|| plan_cut(&pieces, 500, &bytes))
        };
        let one = run(1);
        let four = run(4);
        assert!(!one.output.is_empty());
        assert_eq!(one.output, four.output);
        assert_eq!(one.omitted, four.omitted);
    }
}
