//! Check for possible calls in admitted files whose graph can be incomplete.

use std::collections::BTreeMap;

use aho_corasick::{AhoCorasick, AhoCorasickKind};
use regex_syntax::{is_meta_character, is_word_character};

use super::build::{FileStamp, GRAPH_PARSE_BUDGET_BYTES, Graph};
use super::walk::Walk;
use crate::cmd::search::universe::{LeftOut, Read};
use crate::output::counted_form;

const MAX_PATTERN_BYTES: usize = 512 * 1024;
const MAX_COMPLETENESS_REREAD_BYTES: usize = GRAPH_PARSE_BUDGET_BYTES;

#[derive(Clone, Copy)]
pub(super) struct Limits {
    pub(super) pattern_bytes: usize,
    pub(super) reread_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            pattern_bytes: MAX_PATTERN_BYTES,
            reread_bytes: MAX_COMPLETENESS_REREAD_BYTES,
        }
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Counts {
    pub(super) files: usize,
    pub(super) matched: usize,
}

#[derive(Clone, Copy)]
enum Stop {
    PatternCap,
    PlannedByteCap,
    ActualByteCap,
    MatcherFailed,
}

impl Stop {
    fn description(self) -> &'static str {
        match self {
            Self::PatternCap => "pattern cap",
            Self::PlannedByteCap => "byte cap (planned)",
            Self::ActualByteCap => "byte cap (actual)",
            Self::MatcherFailed => "matcher did not compile",
        }
    }
}

pub(super) struct Check {
    pub(super) complete: bool,
    pub(super) rows: BTreeMap<&'static str, Counts>,
    pub(super) pattern_bytes: usize,
    pub(super) reread_bytes: usize,
    stop: Option<(Stop, usize)>,
    pub(super) read_failed: usize,
    pub(super) now_left_out: usize,
    pub(super) accounting_notice: Option<String>,
}

impl Check {
    /// If either count does not balance, mark coverage incomplete but keep the walk.
    pub(super) fn with_accounting(
        mut self,
        graph: &Graph,
        not_code: usize,
        code_left_out: usize,
        candidates: usize,
    ) -> Self {
        let parsed = graph.files.len();
        let unparsed = graph.unparsed.len();
        let admitted = graph.admitted;
        if parsed + unparsed != admitted || not_code + code_left_out + admitted != candidates {
            self.complete = false;
            self.accounting_notice = Some(format!(
                "coverage: file counts do not balance; parsed: {parsed}; unparsed: {unparsed}; admitted: {admitted}; not code: {not_code}; code left out: {code_left_out}; candidates: {candidates}"
            ));
        }
        self
    }

    pub(super) fn notice(&self) -> Option<String> {
        self.stop.map(|(stop, files)| {
            let phrase = counted_form(
                files == 1,
                "file counts as a match",
                "files count as matches",
            );
            format!("class A {}: {files} {phrase}", stop.description())
        })
    }

    fn count_match(&mut self, reason: &'static str) {
        self.rows.entry(reason).or_default().matched += 1;
        self.complete = false;
    }

    fn count_all(&mut self, stop: Stop) {
        let mut files = 0;
        for row in self.rows.values_mut() {
            row.matched = row.files;
            files += row.files;
        }
        self.stop = Some((stop, files));
        self.complete = false;
    }
}

/// Use the same admitted indices as the build. A parsed file with a syntax
/// error retains its edges. Only the incomplete coverage joins the re-read set.
fn class_a(graph: &Graph) -> impl Iterator<Item = (FileStamp, &'static str)> {
    graph
        .unparsed
        .iter()
        .map(|(file, reason)| (*file, reason.key()))
        .chain(
            graph
                .syntax_errors
                .iter()
                .map(|file| (*file, "syntax_error")),
        )
}

/// Include the requested name even when the parsed graph has no seed key.
/// Charge the escaped alternation as before, but compile the literal names.
/// Count all names even when they no longer fit.
fn pattern<'a>(walk: &'a Walk<'_>, limit: usize) -> (Vec<&'a str>, usize) {
    let mut literals = Vec::new();
    let mut bytes = 0;
    let names = walk
        .expanded_names
        .iter()
        .map(|name| name.as_str())
        .filter(|name| *name != walk.seed);
    for (index, name) in std::iter::once(walk.seed).chain(names).enumerate() {
        let escapes = name.chars().filter(|&c| is_meta_character(c)).count();
        bytes += name.len() + escapes + usize::from(index > 0);
        if bytes <= limit {
            literals.push(name);
        }
    }
    (literals, bytes)
}

/// Check the characters outside each literal with the same Unicode word rule
/// as search. Check overlaps so a rejected match cannot hide a longer one.
fn whole_word(matcher: &AhoCorasick, line: &str) -> bool {
    matcher.find_overlapping_iter(line).any(|site| {
        // A nonempty UTF-8 literal cannot match inside a character. The same
        // is not true of an empty literal, so check both boundaries.
        line.get(..site.start())
            .zip(line.get(site.end()..))
            .is_some_and(|(before, after)| {
                !before.chars().next_back().is_some_and(is_word_character)
                    && !after.chars().next().is_some_and(is_word_character)
            })
    })
}

/// Re-read a file through the same read owner as the build. The injected
/// reader returns no source text on a failed or refused read.
pub(super) fn check(
    graph: &Graph,
    walk: &Walk<'_>,
    limits: Limits,
    read: impl FnMut(usize) -> Read,
) -> Check {
    check_with(graph, walk, limits, read, |literals| {
        // The sparse trie adds at most one state per literal byte, plus
        // fixed states. The pattern cap bounds both state and pattern IDs.
        AhoCorasick::builder()
            .kind(Some(AhoCorasickKind::NoncontiguousNFA))
            .build(literals)
    })
}

fn check_with<E>(
    graph: &Graph,
    walk: &Walk<'_>,
    limits: Limits,
    read: impl FnMut(usize) -> Read,
    compile: impl FnOnce(Vec<&str>) -> Result<AhoCorasick, E>,
) -> Check {
    let mut result = Check {
        complete: !walk.cut(),
        rows: BTreeMap::new(),
        pattern_bytes: 0,
        reread_bytes: 0,
        stop: None,
        read_failed: 0,
        now_left_out: 0,
        accounting_notice: None,
    };
    let mut planned = 0usize;
    for (file, reason) in class_a(graph) {
        planned = planned.saturating_add(file.stamp.len);
        result.rows.entry(reason).or_default().files += 1;
    }
    if result.rows.is_empty() {
        return result;
    }
    if planned > limits.reread_bytes {
        result.count_all(Stop::PlannedByteCap);
        return result;
    }
    let (literals, bytes) = pattern(walk, limits.pattern_bytes);
    result.pattern_bytes = bytes;
    if bytes > limits.pattern_bytes {
        result.count_all(Stop::PatternCap);
        return result;
    }
    let Ok(matcher) = compile(literals) else {
        // Never expose the names or the compile error in a notice.
        result.count_all(Stop::MatcherFailed);
        return result;
    };
    reread(graph, limits.reread_bytes, read, &matcher, &mut result);
    result
}

fn reread(
    graph: &Graph,
    limit: usize,
    mut read: impl FnMut(usize) -> Read,
    matcher: &AhoCorasick,
    result: &mut Check,
) {
    let mut over_cap = 0;
    for (file, reason) in class_a(graph) {
        if over_cap > 0 {
            result.count_match(reason);
            over_cap += 1;
            continue;
        }
        let matched = match read(file.index) {
            Read::Text(text) => {
                result.reread_bytes = result.reread_bytes.saturating_add(text.len());
                if result.reread_bytes > limit {
                    over_cap = 1;
                    true
                } else {
                    text.lines().any(|line| whole_word(matcher, line))
                }
            }
            Read::LeftOut(LeftOut::Unreadable) => {
                result.read_failed += 1;
                true
            }
            Read::LeftOut(_) => {
                result.now_left_out += 1;
                true
            }
        };
        if matched {
            result.count_match(reason);
        }
    }
    if over_cap > 0 {
        result.stop = Some((Stop::ActualByteCap, over_cap));
    }
}

#[cfg(test)]
#[path = "complete_tests.rs"]
mod tests;
