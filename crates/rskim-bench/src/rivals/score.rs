//! Scores over frozen truth. Arm errors never enter this module.

use std::collections::{BTreeMap, BTreeSet};

use super::{
    arms::{Arm, Capabilities},
    parse::{Answer, Holder, Item, SkimHolderExclusions},
    tasks::{self, Task, Truth},
    tokens::Cuts,
};
use crate::scoreboard::golden::{
    CallDef, ClashCall, ClashSplit, DefSite, LookupDef, RefSite, SiteRole,
};

#[derive(Debug, Default, PartialEq)]
pub struct SiteScores {
    pub file_recall: f64,
    pub file_precision: f64,
    pub line_recall: f64,
    pub line_precision: f64,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct AtCuts<T> {
    pub full: T,
    pub at_2000: T,
    pub at_8000: T,
}

#[derive(Debug, Default, PartialEq)]
pub struct CutRecall {
    pub at_2000: f64,
    pub at_8000: f64,
}

#[derive(Debug, Default, PartialEq)]
pub struct Sites {
    pub full: SiteScores,
    pub recall: CutRecall,
}

#[derive(Debug, PartialEq)]
pub enum Retrieval {
    Lookup {
        sites: SiteScores,
        located: AtCuts<bool>,
        delivered: Option<AtCuts<bool>>,
    },
    Multi {
        all_sites: Sites,
        code_sites: Sites,
    },
    Clash {
        sites: Sites,
        assignments: Option<Assignments>,
    },
    NoAnswer {
        correctly_empty: bool,
    },
}

#[derive(Debug, PartialEq)]
pub enum Assignments {
    Exact { coverage: f64, errors: usize },
    None { correctly_unsplit: bool },
}

#[derive(Debug, PartialEq, Eq)]
pub enum HolderScore {
    Unavailable,
    NoTruth,
    Measured {
        right: usize,
        n: usize,
        ambiguous_top_label: usize,
    },
}

#[derive(Debug, PartialEq)]
pub struct Score {
    pub retrieval: Retrieval,
    pub holder: HolderScore,
}

type Lines<'a> = BTreeSet<(&'a str, u32)>;

#[must_use]
pub fn score(
    arm: Arm,
    task: &Task<'_>,
    answer: &Answer,
    cuts: Cuts,
    excluded: &SkimHolderExclusions<'_>,
) -> Score {
    Score {
        retrieval: retrieval(arm.capabilities(), task.truth(), answer, cuts),
        holder: holders(arm, task.holders(), answer, |path, line| {
            excluded.reason(path, line).is_some()
        }),
    }
}

fn fraction(numerator: usize, denominator: usize) -> f64 {
    if denominator == 0 {
        return 0.0;
    }
    numerator as f64 / denominator as f64
}

fn compare(truth: &Lines<'_>, answer: &Lines<'_>) -> SiteScores {
    let truth_files: BTreeSet<_> = truth.iter().map(|&(path, _)| path).collect();
    let answer_files: BTreeSet<_> = answer.iter().map(|&(path, _)| path).collect();
    let common_files = truth_files.intersection(&answer_files).count();
    let common_lines = truth.intersection(answer).count();
    SiteScores {
        file_recall: fraction(common_files, truth_files.len()),
        file_precision: fraction(common_files, answer_files.len()),
        line_recall: fraction(common_lines, truth.len()),
        line_precision: fraction(common_lines, answer.len()),
    }
}

impl AtCuts<bool> {
    fn from_first(line: Option<usize>, cuts: Cuts) -> Self {
        Self {
            full: line.is_some(),
            at_2000: line.is_some_and(|line| line <= cuts.at_2000),
            at_8000: line.is_some_and(|line| line <= cuts.at_8000),
        }
    }
}

struct AnswerLines<'a> {
    full: Lines<'a>,
    at_2000: Lines<'a>,
    at_8000: Lines<'a>,
}

impl<'a> AnswerLines<'a> {
    fn new(items: &'a [Item], cuts: Cuts) -> Self {
        let at = |limit| {
            items
                .iter()
                .filter(|item| item.stdout_line <= limit)
                .map(site)
                .collect()
        };
        Self {
            full: items.iter().map(site).collect(),
            at_2000: at(cuts.at_2000),
            at_8000: at(cuts.at_8000),
        }
    }

    fn against(&self, truth: &Lines<'_>) -> Sites {
        Sites {
            full: compare(truth, &self.full),
            recall: CutRecall {
                at_2000: fraction(truth.intersection(&self.at_2000).count(), truth.len()),
                at_8000: fraction(truth.intersection(&self.at_8000).count(), truth.len()),
            },
        }
    }
}

fn site(item: &Item) -> (&str, u32) {
    (&item.path, item.line)
}

fn ref_site(site: &RefSite) -> (&str, u32) {
    (&site.path, site.line)
}

fn retrieval(caps: Capabilities, truth: &Truth<'_>, answer: &Answer, cuts: Cuts) -> Retrieval {
    match truth {
        Truth::Lookup { def, sites } => {
            let truth = sites.as_ref().map_or_else(
                || BTreeSet::from([(def.path.as_str(), def.line)]),
                |sites| {
                    sites
                        .iter()
                        .map(|(path, line)| (path.as_str(), *line))
                        .collect()
                },
            );
            lookup_score(caps.span, def, &truth, &answer.items, cuts)
        }
        Truth::Multi { sites } => {
            // These are the roles the independent oracle can confirm.
            let code = sites
                .iter()
                .filter(|s| matches!(s.role, SiteRole::Def | SiteRole::Call | SiteRole::Import));
            let lines = AnswerLines::new(&answer.items, cuts);
            Retrieval::Multi {
                all_sites: lines.against(&sites.iter().map(ref_site).collect()),
                code_sites: lines.against(&code.map(ref_site).collect()),
            }
        }
        Truth::Clash {
            defs,
            calls,
            split,
            sites,
        } => {
            let truth = sites.as_ref().map_or_else(
                || {
                    defs.iter()
                        .map(|s| (s.path.as_str(), s.line))
                        .chain(calls.iter().map(|s| (s.path.as_str(), s.line)))
                        .collect()
                },
                |sites| {
                    sites
                        .iter()
                        .map(|(path, line)| (path.as_str(), *line))
                        .collect()
                },
            );
            Retrieval::Clash {
                sites: AnswerLines::new(&answer.items, cuts).against(&truth),
                assignments: caps
                    .assignment
                    .then(|| split_score(*split, defs, calls, &answer.items)),
            }
        }
        Truth::NoAnswer(_) => Retrieval::NoAnswer {
            correctly_empty: answer.empty && answer.items.is_empty(),
        },
    }
}

fn lookup_score(
    has_span: bool,
    def: &LookupDef,
    truth: &Lines<'_>,
    items: &[Item],
    cuts: Cuts,
) -> Retrieval {
    let located = || {
        items.iter().filter(|hit| {
            hit.path == def.path && (def.first_line..=def.end_line).contains(&hit.line)
        })
    };
    let delivered = || {
        located()
            .filter_map(|hit| {
                let span = hit.span.as_ref()?;
                if span.first > def.first_line || span.last < def.end_line {
                    return None;
                }
                span.delivered_at
            })
            .min()
    };
    Retrieval::Lookup {
        sites: compare(truth, &items.iter().map(site).collect()),
        located: AtCuts::from_first(located().map(|hit| hit.stdout_line).min(), cuts),
        delivered: has_span.then(|| AtCuts::from_first(delivered(), cuts)),
    }
}

fn split_score(
    split: ClashSplit,
    defs: &[DefSite],
    calls: &[ClashCall],
    items: &[Item],
) -> Assignments {
    let claimed: BTreeSet<_> = items
        .iter()
        .filter_map(|item| Some((site(item), item.assignment?)))
        .collect();
    if split == ClashSplit::None {
        return Assignments::None {
            correctly_unsplit: claimed.is_empty(),
        };
    }
    let expected: BTreeMap<_, _> = calls
        .iter()
        .filter_map(|call| {
            let CallDef::Index(index) = call.def else {
                return None;
            };
            let def = defs.get(index)?;
            Some((
                (call.path.as_str(), call.line),
                (def.path.as_str(), def.line),
            ))
        })
        .collect();
    let covered: BTreeSet<_> = claimed
        .iter()
        .map(|&(site, _)| site)
        .filter(|site| expected.contains_key(site))
        .collect();
    let errors = claimed
        .iter()
        .filter(|&&((path, line), def)| expected.get(&(path, line)) != Some(&(path, def)))
        .count();
    Assignments::Exact {
        coverage: fraction(covered.len(), calls.len()),
        errors,
    }
}

fn holders(
    arm: Arm,
    truth: &BTreeMap<(String, u32), tasks::Holder>,
    answer: &Answer,
    excluded: impl Fn(&str, u32) -> bool,
) -> HolderScore {
    if !arm.capabilities().holder {
        return HolderScore::Unavailable;
    }
    if truth.is_empty() {
        return HolderScore::NoTruth;
    }
    let claims: BTreeMap<_, _> = answer
        .items
        .iter()
        .filter_map(|item| Some((site(item), item.holder.as_ref()?)))
        .collect();
    let mut right = 0;
    let mut n = 0;
    let mut ambiguous_top_label = 0;
    for ((path, line), frozen) in truth {
        if arm == Arm::Skim && excluded(path, *line) {
            ambiguous_top_label += 1;
            continue;
        }
        n += 1;
        // The skim text labels carry only a name, not a declaration line.
        // Truth integrity has already verified the holder span for this site.
        let correct = match (frozen, claims.get(&(path.as_str(), *line))) {
            (tasks::Holder::Module(_), Some(Holder::Module)) => true,
            (tasks::Holder::Span(span), Some(Holder::Name(name))) => span.name == *name,
            _ => false,
        };
        right += usize::from(correct);
    }
    HolderScore::Measured {
        right,
        n,
        ambiguous_top_label,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
#[path = "score_tests.rs"]
mod tests;
