//! Select whole groups and definition bodies under a search token limit.

use std::fmt::Write as _;

use super::render::{self, Rendered, Report, UsualView};
use super::scan::{BodyOmission, DefinitionSite, ScanOutput};
use crate::output::{elision_marker_with_remedy, escape_text, quote_path};

const MAX_COUNTED_BODIES: usize = 20;
const MAX_DROP_RETRIES: usize = 3;
/// The longest byte sequence in the cl100k vocabulary is 128 bytes.
/// This lower bound rules out large views without passing them to the counter.
const CL100K_MAX_TOKEN_BYTES: usize = 128;
const TOKENIZER_NOTE: &str = "skim search: cl100k unavailable; limit is in bytes; no bodies";
const NO_BODY_NOTE: &str = "skim search: no qualifying definition";

#[derive(Clone, Copy)]
enum Measure<'a> {
    Bytes,
    Tokens(&'a dyn Fn(&str) -> usize),
}

impl Measure<'_> {
    fn cost(self, text: &str) -> usize {
        match self {
            Self::Bytes => text.len(),
            Self::Tokens(count) => count(text),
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
        self.total() - self.0[Reason::Inside as usize]
    }
}

struct Candidate<'a> {
    site: &'a DefinitionSite,
    place: String,
    name: String,
    text: String,
    escaped: usize,
}

struct Bodies<'a> {
    candidates: Vec<Candidate<'a>>,
    fixed: Omissions,
    weaker: usize,
    unparsed: u64,
}

impl<'a> Bodies<'a> {
    fn new(scan: &'a ScanOutput) -> Self {
        let store = &scan.budget_definitions;
        let mut result = Self {
            candidates: Vec::new(),
            fixed: Omissions::default(),
            weaker: store.weaker_sites,
            unparsed: scan.parse.unlabelled_files,
        };
        result.fixed.add(Reason::FileSiteCap, store.file_site_cap);
        result
            .fixed
            .add(Reason::GlobalSiteCap, store.global_site_cap);
        for site in &store.sites {
            match &site.body {
                Err(reason) => result.fixed.add(
                    match reason {
                        BodyOmission::TooManyLines => Reason::LineCap,
                        BodyOmission::TooManyBytes => Reason::ByteCap,
                        BodyOmission::FileCap => Reason::FileCap,
                    },
                    1,
                ),
                Ok(_) if result.candidates.len() == MAX_COUNTED_BODIES => {
                    result.fixed.add(Reason::BodyLimit, 1);
                }
                Ok(body) => {
                    let place = format!(
                        "{}:{}-{}",
                        quote_path(&site.path),
                        site.first_line,
                        site.last_line
                    );
                    result.candidates.push(Candidate {
                        site,
                        name: escape_text(&site.name).into_owned(),
                        text: format!("def {place}:\n{}", body.as_str()),
                        place,
                        escaped: body.lines_escaped,
                    });
                }
            }
        }
        result
    }

    fn empty(&self) -> bool {
        self.candidates.is_empty() && self.fixed.total() == 0
    }

    fn full(&self) -> Vec<usize> {
        let mut kept = Vec::new();
        for index in 0..self.candidates.len() {
            if !self.covered(index, &kept) {
                kept.push(index);
            }
        }
        kept
    }

    fn covered(&self, index: usize, kept: &[usize]) -> bool {
        let inner = self.candidates[index].site;
        kept.iter()
            .take_while(|&&outer| outer < index)
            .any(|&outer| {
                let outer = self.candidates[outer].site;
                outer.path == inner.path
                    && outer.first_line <= inner.first_line
                    && inner.last_line <= outer.last_line
            })
    }

    fn choice<'b>(&'b self, kept: &'b [usize]) -> BodyChoice<'b, 'a> {
        let mut omitted = self.fixed;
        let mut budget = Vec::new();
        for (index, body) in self.candidates.iter().enumerate() {
            if kept.contains(&index) {
                continue;
            }
            if self.covered(index, kept) {
                omitted.add(Reason::Inside, 1);
            } else {
                omitted.add(Reason::Budget, 1);
                budget.push(body);
            }
        }
        BodyChoice {
            bodies: self,
            kept,
            omitted,
            budget,
        }
    }
}

struct BodyChoice<'b, 'a> {
    bodies: &'b Bodies<'a>,
    kept: &'b [usize],
    omitted: Omissions,
    budget: Vec<&'b Candidate<'a>>,
}

impl BodyChoice<'_, '_> {
    fn write(&self, text: &mut String, names: usize) {
        let shown = self.kept.len();
        let omitted = self.omitted.total();
        let unparsed = self.bodies.unparsed;
        if shown > 1 || omitted > 0 || (shown > 0 && unparsed > 0) {
            let _ = write!(text, "bodies: {shown} of {}", shown + omitted);
            for reason in Reason::ALL {
                let count = self.omitted.0[reason as usize];
                if count > 0 {
                    let _ = write!(text, "; {count} {}", reason.label());
                }
            }
            if self.bodies.weaker > 0 {
                let _ = write!(text, "; {} weaker", self.bodies.weaker);
            }
            if unparsed > 0 {
                let _ = write!(text, "; {unparsed} unparsed files");
            }
            text.push('\n');
            for &index in self.kept {
                let body = &self.bodies.candidates[index];
                let _ = writeln!(text, "  {} {}", body.place, body.name);
            }
            for body in self.budget.iter().take(names) {
                text.push_str(&omitted_name(body));
            }
        }
        for &index in self.kept {
            text.push_str(&self.bodies.candidates[index].text);
        }
    }

    fn reserve_names(&self, measure: Measure<'_>, room: &mut usize) -> usize {
        self.budget
            .iter()
            .take_while(|body| {
                let name = omitted_name(body);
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

    fn escaped(&self) -> usize {
        self.kept
            .iter()
            .map(|&i| self.bodies.candidates[i].escaped)
            .sum()
    }
}

fn omitted_name(body: &Candidate<'_>) -> String {
    format!(
        "  {} {}: budget; use skim FILE --symbol NAME\n",
        body.place, body.name
    )
}

struct Frame<'a> {
    total: String,
    word: bool,
    limit: usize,
    /// This view supplies both the usual groups and the count for a word body answer.
    usual: &'a UsualView,
}

impl Frame<'_> {
    fn word_body(&self, bodies: &BodyChoice<'_, '_>) -> bool {
        self.word && !bodies.kept.is_empty()
    }

    fn marker(&self, bodies: Option<&BodyChoice<'_, '_>>, prefix: usize) -> Option<String> {
        let omit_usual = bodies.is_some_and(|b| self.word_body(b));
        let (shown, total) = if omit_usual {
            (0, 0)
        } else {
            (
                self.usual.records(prefix),
                self.usual.records(self.usual.len()),
            )
        };
        let kept = bodies.map_or(0, |b| b.kept.len());
        let lost = bodies.map_or(0, |b| b.omitted.cut());
        let (shown, total, unit) = if total > shown || lost > 0 {
            let unit = if bodies.is_some() {
                "results"
            } else {
                "match lines"
            };
            (shown + kept, total + kept + lost, unit)
        } else if !omit_usual && prefix < self.usual.len() {
            (prefix, self.usual.len(), "output groups")
        } else {
            return None;
        };
        let remedy = if lost > 0 {
            "use a larger --tokens N or skim FILE --symbol NAME".to_owned()
        } else {
            format!("use --tokens {} or larger", self.limit.saturating_mul(2))
        };
        elision_marker_with_remedy(shown, total, unit, &remedy)
    }

    fn join(
        &self,
        bodies: Option<&BodyChoice<'_, '_>>,
        prefix: usize,
        names: usize,
        trailer_only: bool,
    ) -> Rendered {
        let mut stdout = String::new();
        let mut stderr = self.usual.stderr.clone();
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
            if bodies.is_some_and(|b| self.word_body(b)) {
                let count = self.usual.records(self.usual.len());
                let noun = if count == 1 { "line" } else { "lines" };
                let _ = writeln!(
                    stdout,
                    "{count} usual {noun} not shown; use the same search without --def"
                );
            } else {
                self.usual.write_prefix(&mut stdout, prefix);
            }
        }
        if let Some(marker) = self.marker(bodies, prefix) {
            let mut notice = format!("skim search: {marker}");
            if let Some(first) = bodies.and_then(|b| b.budget.first()) {
                let _ = write!(
                    notice,
                    "; first body left out: {} {}",
                    first.place, first.name
                );
            }
            stderr.insert(0, notice);
            let _ = writeln!(stdout, "{marker}");
        }
        stdout.push_str(&self.total);
        Rendered { stdout, stderr }
    }
}

fn usual_for(report: &Report<'_>, bodies: &BodyChoice<'_, '_>) -> Option<UsualView> {
    if render::word_view(report) || bodies.kept.is_empty() {
        return None;
    }
    let sites: Vec<_> = bodies
        .kept
        .iter()
        .map(|&i| bodies.bodies.candidates[i].site)
        .collect();
    Some(render::usual_view(report, &sites))
}

fn frame<'a>(report: &Report<'_>, usual: &'a UsualView, limit: usize) -> Frame<'a> {
    Frame {
        total: format!("{}\n", render::total_line(report)),
        word: render::word_view(report),
        usual,
        limit,
    }
}

pub(super) fn render(
    report: &Report<'_>,
    limit: usize,
    is_ready: impl FnOnce() -> bool,
    counter: impl Fn(&str) -> usize,
) -> Rendered {
    if report.scan.total_lines() == 0 {
        let mut stderr = vec![render::no_match_line(report.query, report.scan)];
        if report.layout.def {
            stderr.push(NO_BODY_NOTE.to_owned());
        }
        return Rendered {
            stdout: String::new(),
            stderr,
        };
    }
    let usual = render::usual_view(report, &[]);
    let bodies = report.layout.def.then(|| Bodies::new(report.scan));
    let qualified = bodies.as_ref().filter(|b| !b.empty());
    let full_indices = qualified.map_or_else(Vec::new, Bodies::full);
    let full_bodies = qualified.map(|b| b.choice(&full_indices));
    let filtered = full_bodies.as_ref().and_then(|b| usual_for(report, b));
    let full_view = filtered.as_ref().unwrap_or(&usual);
    let full =
        frame(report, full_view, limit).join(full_bodies.as_ref(), full_view.len(), 0, false);
    let no_body = report.layout.def && qualified.is_none();
    let note = |mut answer: Rendered| {
        if no_body {
            answer.stderr.push(NO_BODY_NOTE.to_owned());
        }
        answer
    };
    if full.stdout.len() <= limit {
        return note(full);
    }
    if !is_ready() {
        let (mut answer, _) = fill(report, &usual, None, limit, Measure::Bytes);
        if !report.layout.def && full.stdout.len() <= answer.stdout.len() {
            answer = full;
        }
        answer.stderr.push(TOKENIZER_NOTE.to_owned());
        return note(answer);
    }
    let measure = Measure::Tokens(&counter);
    if measure.fits(&full.stdout, limit) {
        return note(full);
    }
    let (answer, min) = fill(report, &usual, qualified, limit, measure);
    if !report.layout.def && measure.fits(&full.stdout, measure.cost(&min.stdout)) {
        return full;
    }
    note(answer)
}

/// Reserve the frame first. A failed body does not end the walk. Usual groups
/// keep a prefix, and the final joined count handles merges at group boundaries.
fn fill(
    report: &Report<'_>,
    usual: &UsualView,
    bodies: Option<&Bodies<'_>>,
    limit: usize,
    measure: Measure<'_>,
) -> (Rendered, Rendered) {
    let base = frame(report, usual, limit);
    let mut kept = Vec::new();
    if let Some(bodies) = bodies {
        for index in 0..bodies.candidates.len() {
            if bodies.covered(index, &kept) {
                continue;
            }
            kept.push(index);
            let trial = bodies.choice(&kept);
            if !measure.fits(&base.join(Some(&trial), 0, 0, false).stdout, limit) {
                kept.pop();
            }
        }
    }
    let choice = bodies.map(|b| b.choice(&kept));
    let mut filtered = choice.as_ref().and_then(|b| usual_for(report, b));
    let view = frame(report, filtered.as_ref().unwrap_or(usual), limit);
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
    let none = bodies.map(|b| b.choice(&[]));
    let min = base.join(none.as_ref(), 0, 0, true);
    for _ in 0..=MAX_DROP_RETRIES {
        let choice = bodies.map(|b| b.choice(&kept));
        let retry_view = frame(report, filtered.as_ref().unwrap_or(usual), limit);
        let joined = retry_view.join(choice.as_ref(), prefix, names, false);
        if measure.fits(&joined.stdout, limit) {
            return (joined, min);
        }
        if prefix > 0 {
            prefix -= 1;
        } else if kept.pop().is_some() {
            let choice = bodies.map(|b| b.choice(&kept));
            filtered = choice.as_ref().and_then(|b| usual_for(report, b));
            let retry_view = frame(report, filtered.as_ref().unwrap_or(usual), limit);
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
    (min.clone(), min)
}

#[cfg(test)]
#[path = "budget_tests.rs"]
mod tests;
