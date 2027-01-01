//! Select whole groups and definition bodies under a search token limit.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::Path;

use super::render::{self, Rendered, Report, UsualView};
use super::scan::{BodyOmission, DefinitionSite, ScanOutput};
use super::token_parts::TokenCount;
use crate::output::{elision_marker_with_remedy, escape_text, quote_path};

const MAX_COUNTED_BODIES: usize = 20;
const MAX_OMISSION_NAMES: usize = 20;
const MAX_NOTICE_NAMES: usize = 3;
const MAX_DROP_RETRIES: usize = 3;
/// The longest byte sequence in the cl100k vocabulary is 128 bytes.
/// This lower bound rules out large views without passing them to the counter.
const CL100K_MAX_TOKEN_BYTES: usize = 128;
const TOKENIZER_NOTE: &str = "skim search: cl100k unavailable; limit is in bytes";
const NO_BODY_NOTE: &str = "skim search: no qualifying definition";

#[derive(Clone, Copy)]
enum Measure<'a> {
    Bytes,
    Tokens(&'a dyn TokenCount),
}

impl Measure<'_> {
    fn cost(self, text: &str) -> usize {
        match self {
            Self::Bytes => text.len(),
            Self::Tokens(count) => count.trial(text),
        }
    }

    fn lower_bound(self, bytes: usize) -> usize {
        match self {
            Self::Bytes => bytes,
            Self::Tokens(_) => bytes.div_ceil(CL100K_MAX_TOKEN_BYTES),
        }
    }

    fn fits(self, text: &str, limit: usize) -> bool {
        self.lower_bound(text.len()) <= limit && self.cost(text) <= limit
    }

    /// [`Self::fits`] for a text that prints: count the whole text one more time.
    fn fits_whole(self, text: &str, limit: usize) -> bool {
        self.fits(text, limit)
            && match self {
                Self::Bytes => true,
                Self::Tokens(count) => count.whole(text) <= limit,
            }
    }
}

#[derive(Clone, Copy)]
enum Reason {
    LineCap,
    ByteCap,
    FileCap,
    FileSiteCap,
    GlobalSiteCap,
    BodyLimit,
    Budget,
    Inside,
}

impl Reason {
    const ALL: [Self; 8] = [
        Self::LineCap,
        Self::ByteCap,
        Self::FileCap,
        Self::FileSiteCap,
        Self::GlobalSiteCap,
        Self::BodyLimit,
        Self::Budget,
        Self::Inside,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::LineCap => "line cap",
            Self::ByteCap => "byte cap",
            Self::FileCap => "file cap",
            Self::FileSiteCap => "per-file site cap",
            Self::GlobalSiteCap => "global site cap",
            Self::BodyLimit => "body limit",
            Self::Budget => "budget",
            Self::Inside => "inside a printed body",
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Omissions([usize; Reason::ALL.len()]);

impl Omissions {
    fn add(&mut self, reason: Reason, count: usize) {
        self.0[reason as usize] += count;
    }

    fn total(self) -> usize {
        self.0.iter().sum()
    }

    fn cut(self) -> usize {
        self.total() - self.count(Reason::Inside)
    }

    fn count(self, reason: Reason) -> usize {
        self.0[reason as usize]
    }

    /// What helps to read the rest. A larger N does not help against a fixed cap,
    /// and a site past a site cap has no name to read.
    fn remedy(self, usual_cut: bool) -> &'static str {
        const READABLE: [Reason; 4] = [
            Reason::LineCap,
            Reason::ByteCap,
            Reason::FileCap,
            Reason::BodyLimit,
        ];
        if usual_cut || self.count(Reason::Budget) > 0 {
            if self.cut() > 0 {
                "use a larger --tokens N or skim FILE --symbol NAME"
            } else {
                "use a larger --tokens N"
            }
        } else if READABLE.into_iter().any(|reason| self.count(reason) > 0) {
            "use skim FILE --symbol NAME"
        } else {
            "narrow the query or use -g GLOB"
        }
    }
}

struct Site<'a> {
    source: &'a DefinitionSite,
    body: Result<Body, Reason>,
}

struct Body {
    text: String,
    escaped: usize,
}

struct Bodies<'a> {
    sites: Vec<Site<'a>>,
    fixed: Omissions,
    weaker: usize,
    unparsed: u64,
}

impl<'a> Bodies<'a> {
    fn new(scan: &'a ScanOutput) -> Self {
        let store = &scan.budget_definitions;
        let mut result = Self {
            sites: Vec::with_capacity(store.sites.len()),
            fixed: Omissions::default(),
            weaker: store.weaker_sites,
            unparsed: scan.parse.unlabelled_files,
        };
        result.fixed.add(Reason::FileSiteCap, store.file_site_cap);
        result
            .fixed
            .add(Reason::GlobalSiteCap, store.global_site_cap);
        let mut count = 0;
        for source in &store.sites {
            let body = match &source.body {
                Err(BodyOmission::TooManyLines) => Err(Reason::LineCap),
                Err(BodyOmission::TooManyBytes) => Err(Reason::ByteCap),
                Err(BodyOmission::FileCap) => Err(Reason::FileCap),
                Ok(_) if count == MAX_COUNTED_BODIES => Err(Reason::BodyLimit),
                Ok(body) => {
                    count += 1;
                    let mut text = format!("def {}:", place(source));
                    render::append_doc_words(&mut text, " ", &source.doc_words);
                    render::append_doc_limit(&mut text, source.doc_limited);
                    text.push('\n');
                    text.push_str(body.as_str());
                    Ok(Body {
                        text,
                        escaped: body.lines_escaped,
                    })
                }
            };
            result.sites.push(Site { source, body });
        }
        result
    }

    fn qualifying_count(&self) -> usize {
        self.sites.len() + self.fixed.total()
    }

    fn available(&self) -> impl Iterator<Item = usize> {
        self.sites
            .iter()
            .enumerate()
            .filter_map(|(index, site)| site.body.is_ok().then_some(index))
    }

    /// Try all names at the best score that fits before any additional comment body.
    fn select(&self, include_comment: bool, mut fits: impl FnMut(&[usize]) -> bool) -> Vec<usize> {
        let mut names: Vec<_> = self
            .available()
            .filter(|&i| self.sites[i].source.name_words > 0)
            .collect();
        names.sort_by_key(|&i| std::cmp::Reverse(self.sites[i].source.name_words));
        let mut kept = Vec::new();
        let mut words = None;
        for index in names {
            let score = self.sites[index].source.name_words;
            if words.is_some_and(|best| score < best) {
                break;
            }
            self.try_body(index, &mut kept, &mut fits);
            if !kept.is_empty() {
                words = Some(score);
            }
        }
        if include_comment {
            for index in self
                .available()
                .filter(|&i| self.sites[i].source.comment_answer)
            {
                self.try_body(index, &mut kept, &mut fits);
            }
        }
        kept
    }

    fn try_body(
        &self,
        index: usize,
        kept: &mut Vec<usize>,
        fits: &mut impl FnMut(&[usize]) -> bool,
    ) {
        if kept.contains(&index) || self.covered(index, kept) {
            return;
        }
        kept.push(index);
        if !fits(kept) {
            kept.pop();
        }
    }

    fn covered(&self, index: usize, kept: &[usize]) -> bool {
        let inner = self.sites[index].source;
        kept.iter().any(|&outer| {
            let outer = self.sites[outer].source;
            outer.path == inner.path
                && outer.first_line <= inner.first_line
                && inner.last_line <= outer.last_line
        })
    }

    fn choice<'b>(&'b self, kept: &'b [usize]) -> BodyChoice<'b, 'a> {
        let mut omitted = self.fixed;
        let mut named = Vec::new();
        let mut named_total = 0;
        let mut weaker = self.weaker;
        let best_words = kept
            .iter()
            .map(|&i| self.sites[i].source.name_words)
            .max()
            .unwrap_or(0);
        for (index, site) in self.sites.iter().enumerate() {
            if kept.contains(&index) {
                continue;
            }
            let lower = site.source.name_words < best_words && !site.source.comment_answer;
            if lower && site.body.is_ok() {
                weaker += 1;
                continue;
            }
            let reason = if self.covered(index, kept) {
                Reason::Inside
            } else {
                site.body.as_ref().err().copied().unwrap_or(Reason::Budget)
            };
            omitted.add(reason, 1);
            if matches!(
                reason,
                Reason::Budget
                    | Reason::LineCap
                    | Reason::ByteCap
                    | Reason::FileCap
                    | Reason::BodyLimit
            ) {
                named_total += 1;
                if named.len() < MAX_OMISSION_NAMES {
                    named.push(NamedOmission {
                        site: site.source,
                        reason,
                    });
                }
            }
        }
        BodyChoice {
            bodies: self,
            kept,
            omitted,
            named,
            named_total,
            weaker,
        }
    }
}

struct BodyChoice<'b, 'a> {
    bodies: &'b Bodies<'a>,
    kept: &'b [usize],
    omitted: Omissions,
    named: Vec<NamedOmission<'a>>,
    named_total: usize,
    weaker: usize,
}

impl BodyChoice<'_, '_> {
    fn write(&self, text: &mut String, names: Option<usize>) {
        let shown = self.kept.len();
        let omitted = self.omitted.total();
        let unparsed = self.bodies.unparsed;
        if let Some(names) = names
            && (shown > 1 || omitted > 0 || (shown > 0 && unparsed > 0))
        {
            let _ = write!(text, "bodies: {shown} of {}", shown + omitted);
            for reason in Reason::ALL {
                let count = self.omitted.count(reason);
                if count > 0 {
                    let _ = write!(text, "; {count} {}", reason.label());
                }
            }
            if self.weaker > 0 {
                let _ = write!(text, "; {} weaker", self.weaker);
            }
            if unparsed > 0 {
                let _ = write!(text, "; {unparsed} unparsed files");
            }
            text.push('\n');
            for site in self.selected_sites() {
                let _ = writeln!(text, "  {}", identity(site));
            }
            for omission in self.named.iter().take(names) {
                text.push_str(&omission.line());
            }
        }
        for body in self.printed() {
            text.push_str(&body.text);
        }
    }

    fn omits_comment(&self) -> bool {
        self.bodies
            .sites
            .iter()
            .enumerate()
            .any(|(index, site)| site.source.comment_answer && !self.kept.contains(&index))
    }

    fn append_notice_names(&self, notice: &mut String) {
        let count = self.named_total;
        if count == 0 {
            return;
        }
        notice.push_str(if count == 1 {
            "; first body left out: "
        } else {
            "; bodies left out: "
        });
        for (index, omission) in self.named.iter().take(MAX_NOTICE_NAMES).enumerate() {
            if index > 0 {
                notice.push_str("; ");
            }
            notice.push_str(&identity(omission.site));
        }
        if count > MAX_NOTICE_NAMES {
            let _ = write!(notice, "; +{} more", count - MAX_NOTICE_NAMES);
        }
    }

    fn reserve_names(&self, measure: Measure<'_>, room: &mut usize) -> usize {
        self.named
            .iter()
            .take_while(|omission| {
                let name = omission.line();
                if measure.lower_bound(name.len()) > *room {
                    return false;
                }
                let cost = measure.cost(&name);
                if cost > *room {
                    return false;
                }
                *room -= cost;
                true
            })
            .count()
    }

    fn selected_sites(&self) -> impl Iterator<Item = &DefinitionSite> {
        self.kept.iter().map(|&i| self.bodies.sites[i].source)
    }

    fn sites(&self) -> Vec<&DefinitionSite> {
        self.selected_sites().collect()
    }

    fn printed(&self) -> impl Iterator<Item = &Body> {
        self.kept
            .iter()
            .filter_map(|&i| self.bodies.sites[i].body.as_ref().ok())
    }

    /// The matching lines of all files that no printed body shows. Two bodies can
    /// share a line, so each line counts one time.
    fn matches_outside(&self, scan: &ScanOutput) -> u64 {
        let inside: HashSet<(&Path, u32)> = self
            .selected_sites()
            .flat_map(|site| {
                site.match_lines
                    .iter()
                    .map(|&line| (site.path.as_path(), line))
            })
            .collect();
        scan.total_lines().saturating_sub(inside.len() as u64)
    }

    fn escaped(&self) -> usize {
        self.printed().map(|body| body.escaped).sum()
    }
}

fn place(site: &DefinitionSite) -> String {
    format!(
        "{}:{}-{}",
        quote_path(&site.path),
        site.first_line,
        site.last_line
    )
}

fn identity(site: &DefinitionSite) -> String {
    let mut text = format!("{} {}", place(site), escape_text(&site.name));
    render::append_doc_words(&mut text, ", ", &site.doc_words);
    render::append_doc_limit(&mut text, site.doc_limited);
    text
}

struct NamedOmission<'a> {
    site: &'a DefinitionSite,
    reason: Reason,
}

impl NamedOmission<'_> {
    fn line(&self) -> String {
        format!(
            "  {}: {}; use skim FILE --symbol NAME\n",
            identity(self.site),
            self.reason.label()
        )
    }
}

struct Frame<'a> {
    report: &'a Report<'a>,
    usual: &'a UsualView<'a>,
}

impl Frame<'_> {
    fn word_body(&self, bodies: &BodyChoice<'_, '_>) -> bool {
        render::word_view(self.report) && !bodies.kept.is_empty()
    }

    fn marker(&self, bodies: Option<&BodyChoice<'_, '_>>, prefix: usize) -> Option<String> {
        let groups = self.usual.len();
        let usual_cut = prefix < groups && !bodies.is_some_and(|b| self.word_body(b));
        let shown = self.usual.records(prefix);
        let total = self.usual.records(groups);
        let kept = bodies.map_or(0, |b| b.kept.len());
        let omitted = bodies.map_or_else(Omissions::default, |b| b.omitted);
        let lost = omitted.cut();
        // A body left out can have its `def` line in the usual view, so a sum of
        // match lines and lost bodies counts one definition two times.
        let (shown, total, unit) = if usual_cut && shown < total {
            let unit = if kept > 0 { "results" } else { "match lines" };
            (shown + kept, total + kept, unit)
        } else if lost > 0 {
            (kept, kept + lost, "bodies")
        } else if usual_cut {
            (prefix, groups, "output groups")
        } else {
            return None;
        };
        elision_marker_with_remedy(shown, total, unit, omitted.remedy(usual_cut))
    }

    fn join(
        &self,
        bodies: Option<&BodyChoice<'_, '_>>,
        prefix: usize,
        names: usize,
        trailer_only: bool,
    ) -> Rendered {
        self.join_detail(bodies, prefix, Some(names), trailer_only)
    }

    fn compact(&self, bodies: &BodyChoice<'_, '_>) -> Option<Rendered> {
        (self.word_body(bodies) && bodies.omits_comment())
            .then(|| self.join_detail(Some(bodies), 0, None, false))
    }

    fn join_detail(
        &self,
        bodies: Option<&BodyChoice<'_, '_>>,
        prefix: usize,
        names: Option<usize>,
        trailer_only: bool,
    ) -> Rendered {
        let mut stdout = String::new();
        let word_body = bodies.filter(|b| self.word_body(b));
        let mut markdown_note = None;
        let mut stderr = if word_body.is_some() {
            Vec::new()
        } else {
            self.usual.stderr.clone()
        };
        if !trailer_only {
            if let Some(bodies) = bodies {
                bodies.write(&mut stdout, names);
                let escaped = bodies.escaped();
                if escaped > 0 {
                    let suffix = if escaped == 1 { "" } else { "s" };
                    stderr.push(format!(
                        "skim search: --def escaped {escaped} definition line{suffix}"
                    ));
                }
            }
            if let Some(bodies) = word_body {
                let count = bodies.matches_outside(self.report.scan);
                if count > 0 {
                    let noun = if count == 1 { "line" } else { "lines" };
                    let _ = writeln!(
                        stdout,
                        "{count} matching {noun} not shown; use the same search without --def"
                    );
                }
            } else {
                markdown_note = self.usual.write_prefix(&mut stdout, prefix);
            }
        }
        if let Some(marker) = self.marker(bodies, prefix) {
            let mut notice = format!("skim search: {marker}");
            if let Some(bodies) = bodies {
                bodies.append_notice_names(&mut notice);
            }
            stderr.insert(0, notice);
            if names.is_some() {
                let _ = writeln!(stdout, "{marker}");
            }
        }
        let cut = self.usual.summary_lines_cut(prefix);
        let _ = writeln!(stdout, "{}", render::total_line(self.report, cut));
        let mut rendered = Rendered { stdout, stderr };
        rendered.prepend_markdown_sections_notice(markdown_note);
        rendered.prepend_cut_line_notice(
            !trailer_only && word_body.is_none() && self.usual.prefix_has_cut_line(prefix),
        );
        rendered
    }
}

fn usual_for<'a>(report: &Report<'a>, bodies: &BodyChoice<'_, '_>) -> Option<UsualView<'a>> {
    if render::word_view(report) || bodies.kept.is_empty() {
        return None;
    }
    Some(render::usual_view(report, &bodies.sites()))
}

fn no_body_note(unparsed: u64) -> String {
    if unparsed == 0 {
        return NO_BODY_NOTE.to_owned();
    }
    let suffix = if unparsed == 1 { "" } else { "s" };
    format!("{NO_BODY_NOTE} in parsed files; {unparsed} unparsed file{suffix}")
}

/// The bodies that a fill can try, for a counter that prepares them.
pub(super) fn body_texts(scan: &ScanOutput, limit: usize) -> Vec<&str> {
    scan.budget_definitions
        .sites
        .iter()
        .filter_map(|site| site.body.as_ref().ok())
        .take(MAX_COUNTED_BODIES)
        .map(|body| body.as_str())
        .filter(|text| text.len().div_ceil(CL100K_MAX_TOKEN_BYTES) <= limit)
        .collect()
}

pub(super) fn render(
    report: &Report<'_>,
    limit: usize,
    is_ready: impl FnOnce() -> bool,
    counter: impl TokenCount,
) -> Rendered {
    if report.scan.total_lines() == 0 {
        let mut stderr = vec![render::no_match_line(report.query, report.scan)];
        if report.layout.def {
            stderr.push(no_body_note(report.scan.parse.unlabelled_files));
        }
        return Rendered {
            stdout: String::new(),
            stderr,
        };
    }
    let usual = render::usual_view(report, &[]);
    let bodies = report.layout.def.then(|| Bodies::new(report.scan));
    let qualified = bodies.as_ref().filter(|b| b.qualifying_count() > 0);
    let full_indices = qualified.map_or_else(Vec::new, |b| b.select(true, |_| true));
    let full_bodies = qualified.map(|b| b.choice(&full_indices));
    let filtered = full_bodies.as_ref().and_then(|b| usual_for(report, b));
    let full_view = filtered.as_ref().unwrap_or(&usual);
    let full = Frame {
        report,
        usual: full_view,
    }
    .join(
        full_bodies.as_ref(),
        full_view.len(),
        MAX_OMISSION_NAMES,
        false,
    );
    let no_body = report.layout.def && qualified.is_none();
    let note = |mut answer: Rendered| {
        if no_body {
            answer
                .stderr
                .push(no_body_note(report.scan.parse.unlabelled_files));
        }
        answer
    };
    if full.stdout.len() <= limit {
        return note(full);
    }
    if !is_ready() {
        let (mut answer, whole) = fill_or_full(report, &usual, None, limit, Measure::Bytes, full);
        let tokenizer_note = if let Some(bodies) = bodies.as_ref().filter(|_| !whole) {
            let count = bodies.qualifying_count();
            let suffix = if count == 1 { "" } else { "s" };
            format!("{TOKENIZER_NOTE}; {count} qualifying definition{suffix} not shown")
        } else {
            TOKENIZER_NOTE.to_owned()
        };
        answer.stderr.push(tokenizer_note);
        return note(answer);
    }
    let measure = Measure::Tokens(&counter);
    if measure.fits_whole(&full.stdout, limit) {
        return note(full);
    }
    note(fill_or_full(report, &usual, qualified, limit, measure, full).0)
}

/// The filled answer. If nothing fits, the marker and total line, or the `full`
/// answer if that is not larger. The flag tells whether the full answer prints.
fn fill_or_full(
    report: &Report<'_>,
    usual: &UsualView<'_>,
    bodies: Option<&Bodies<'_>>,
    limit: usize,
    measure: Measure<'_>,
    full: Rendered,
) -> (Rendered, bool) {
    if let Some(answer) = fill(report, usual, bodies, limit, measure) {
        return (answer, false);
    }
    let none = bodies.map(|b| b.choice(&[]));
    let frame = Frame { report, usual };
    let min = frame.join(none.as_ref(), 0, 0, true);
    let min_cost = measure.cost(&min.stdout);
    if measure.fits(&full.stdout, min_cost) {
        return (full, true);
    }
    // The single name body can be smaller than the minimum frame. Do not
    // change that fallback just because there is also a comment to report.
    if let Some(bodies) = bodies
        && bodies.sites.iter().any(|site| site.source.comment_answer)
    {
        let names = bodies.select(false, |_| true);
        if names.len() == 1
            && let Some(answer) = frame.compact(&bodies.choice(&names))
            && measure.fits(&answer.stdout, min_cost)
        {
            return (answer, false);
        }
    }
    (min, false)
}

/// Reserve the frame first. A failed body does not end the walk. Usual groups
/// keep a prefix, and the final joined count handles merges at group boundaries.
/// `None` if no trial fits.
fn fill(
    report: &Report<'_>,
    usual: &UsualView<'_>,
    bodies: Option<&Bodies<'_>>,
    limit: usize,
    measure: Measure<'_>,
) -> Option<Rendered> {
    let base = Frame { report, usual };
    let mut kept = bodies.map_or_else(Vec::new, |bodies| {
        bodies.select(true, |kept| {
            let trial = bodies.choice(kept);
            measure.fits(&base.join(Some(&trial), 0, 0, false).stdout, limit)
                || base
                    .compact(&trial)
                    .is_some_and(|answer| measure.fits(&answer.stdout, limit))
        })
    });
    let choice = bodies.map(|b| b.choice(&kept));
    let mut filtered = choice.as_ref().and_then(|b| usual_for(report, b));
    let view = Frame {
        report,
        usual: filtered.as_ref().unwrap_or(usual),
    };
    let mut remaining =
        limit.saturating_sub(measure.cost(&view.join(choice.as_ref(), 0, 0, false).stdout));
    let mut names = choice
        .as_ref()
        .map_or(0, |b| b.reserve_names(measure, &mut remaining));
    let mut prefix = 0;
    if !choice.as_ref().is_some_and(|b| view.word_body(b)) {
        for group in view.usual.parts().take(view.usual.len()) {
            if remaining == 0 || measure.lower_bound(group.len()) > remaining {
                break;
            }
            let cost = measure.cost(group);
            if cost > remaining {
                break;
            }
            remaining -= cost;
            prefix += 1;
        }
    }
    for _ in 0..=MAX_DROP_RETRIES {
        let choice = bodies.map(|b| b.choice(&kept));
        let retry_view = Frame {
            report,
            usual: filtered.as_ref().unwrap_or(usual),
        };
        let joined = retry_view.join(choice.as_ref(), prefix, names, false);
        if measure.fits_whole(&joined.stdout, limit) {
            return Some(joined);
        }
        if let Some(compact) = choice
            .as_ref()
            .and_then(|bodies| retry_view.compact(bodies))
            && measure.fits_whole(&compact.stdout, limit)
        {
            return Some(compact);
        }
        if prefix > 0 {
            prefix -= 1;
        } else if kept.pop().is_some() {
            let choice = bodies.map(|b| b.choice(&kept));
            filtered = choice.as_ref().and_then(|b| usual_for(report, b));
            let retry_view = Frame {
                report,
                usual: filtered.as_ref().unwrap_or(usual),
            };
            let mut room = limit.saturating_sub(
                measure.cost(&retry_view.join(choice.as_ref(), 0, 0, false).stdout),
            );
            names = choice
                .as_ref()
                .map_or(0, |b| b.reserve_names(measure, &mut room));
        } else {
            break;
        }
    }
    None
}

#[cfg(test)]
#[path = "budget_tests.rs"]
mod tests;
