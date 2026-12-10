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

/// The uncapped maximum was 949 candidates per file across the four pinned
/// corpora. The probe used the union of frozen seeds and depth-3 caller names
/// per corpus, and counted overlaps before the word check. Allow over 8 times
/// that maximum and bound the number of boundary checks for each file.
pub(super) const MAX_REREAD_CANDIDATES_PER_FILE: usize = 8_192;

#[derive(Clone, Copy)]
pub(super) struct Limits {
    pub(super) pattern_bytes: usize,
    pub(super) reread_bytes: usize,
    candidates_per_file: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            pattern_bytes: MAX_PATTERN_BYTES,
            reread_bytes: MAX_COMPLETENESS_REREAD_BYTES,
            candidates_per_file: MAX_REREAD_CANDIDATES_PER_FILE,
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
    candidate_cap_files: usize,
    max_candidates_per_file: usize,
    pub(super) read_failed: usize,
    pub(super) now_left_out: usize,
    pub(super) accounting_notice: Option<String>,
}

impl Check {
    pub(super) fn max_candidates_per_file(&self) -> usize {
        self.max_candidates_per_file
    }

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
        let stop = self
            .stop
            .map(|(stop, files)| match_notice(stop.description(), files));
        if self.candidate_cap_files == 0 {
            return stop;
        }
        let cap = match_notice("overlap candidate cap", self.candidate_cap_files);
        match stop {
            Some(stop) => Some(format!("{stop}; {cap}")),
            None => Some(cap),
        }
    }

    fn count_match(&mut self, reason: &'static str) {
        self.rows.entry(reason).or_default().matched += 1;
        self.complete = false;
    }

    fn count_all(&mut self, stop: Stop, files: usize) {
        for row in self.rows.values_mut() {
            row.matched = row.files;
        }
        self.stop = Some((stop, files));
        self.complete = false;
    }
}

fn match_notice(reason: &str, files: usize) -> String {
    let phrase = counted_form(
        files == 1,
        "file counts as a match",
        "files count as matches",
    );
    format!("class A {reason}: {files} {phrase}")
}

#[derive(Clone, Copy)]
struct ClassAFile {
    file: FileStamp,
    reason: &'static str,
    also_syntax_error: bool,
}

impl ClassAFile {
    fn reasons(self) -> impl Iterator<Item = &'static str> {
        std::iter::once(self.reason).chain(self.also_syntax_error.then_some("syntax_error"))
    }
}

/// Re-read parsed files with coverage gaps alongside unparsed files. A file
/// with both a use cut and a syntax error needs only one re-read.
fn class_a(graph: &Graph) -> impl Iterator<Item = ClassAFile> {
    graph
        .unparsed
        .iter()
        .map(|(file, reason)| ClassAFile {
            file: *file,
            reason: reason.key(),
            also_syntax_error: false,
        })
        .chain(
            graph
                .syntax_errors
                .iter()
                .filter(|file| !graph.use_cuts.contains_key(&file.index))
                .map(|file| ClassAFile {
                    file: *file,
                    reason: "syntax_error",
                    also_syntax_error: false,
                }),
        )
        .chain(graph.use_cuts.values().map(|cut| ClassAFile {
            file: cut.file,
            reason: cut.reason.key(),
            also_syntax_error: cut.syntax_error,
        }))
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
        .filter(|name| !walk.seeds.contains(name));
    for (index, name) in walk.seeds.iter().chain(names).enumerate() {
        let escapes = name.chars().filter(|&c| is_meta_character(c)).count();
        bytes += name.len() + escapes + usize::from(index > 0);
        if bytes <= limit {
            literals.push(name);
        }
    }
    (literals, bytes)
}

#[derive(Debug)]
struct CandidateCap;

/// Check the characters outside each literal with the same Unicode word rule
/// as search. Check overlaps so a rejected match cannot hide a longer one.
/// Report the cap only when the iterator yields a candidate past the budget.
fn whole_word(
    matcher: &AhoCorasick,
    line: &str,
    remaining: &mut usize,
) -> Result<bool, CandidateCap> {
    for site in matcher.find_overlapping_iter(line) {
        *remaining = remaining.checked_sub(1).ok_or(CandidateCap)?;
        // A nonempty UTF-8 literal cannot match inside a character. The same
        // is not true of an empty literal, so check both boundaries.
        if line
            .get(..site.start())
            .zip(line.get(site.end()..))
            .is_some_and(|(before, after)| {
                !before.chars().next_back().is_some_and(is_word_character)
                    && !after.chars().next().is_some_and(is_word_character)
            })
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn file_matches(
    matcher: &AhoCorasick,
    text: &str,
    remaining: &mut usize,
) -> Result<bool, CandidateCap> {
    for line in text.lines() {
        if whole_word(matcher, line, remaining)? {
            return Ok(true);
        }
    }
    Ok(false)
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
        // A use cut is known loss even if the seed is absent on the re-read.
        complete: !walk.cut() && graph.use_cuts.is_empty(),
        rows: BTreeMap::new(),
        pattern_bytes: 0,
        reread_bytes: 0,
        stop: None,
        candidate_cap_files: 0,
        max_candidates_per_file: 0,
        read_failed: 0,
        now_left_out: 0,
        accounting_notice: None,
    };
    let mut planned = 0usize;
    let mut planned_files = 0;
    for entry in class_a(graph) {
        planned_files += 1;
        planned = planned.saturating_add(entry.file.stamp.len);
        for reason in entry.reasons() {
            result.rows.entry(reason).or_default().files += 1;
        }
    }
    if result.rows.is_empty() {
        return result;
    }
    if planned > limits.reread_bytes {
        result.count_all(Stop::PlannedByteCap, planned_files);
        return result;
    }
    let (literals, bytes) = pattern(walk, limits.pattern_bytes);
    result.pattern_bytes = bytes;
    if bytes > limits.pattern_bytes {
        result.count_all(Stop::PatternCap, planned_files);
        return result;
    }
    let Ok(matcher) = compile(literals) else {
        // Never expose the names or the compile error in a notice.
        result.count_all(Stop::MatcherFailed, planned_files);
        return result;
    };
    reread(graph, limits, read, &matcher, &mut result);
    result
}

fn reread(
    graph: &Graph,
    limits: Limits,
    mut read: impl FnMut(usize) -> Read,
    matcher: &AhoCorasick,
    result: &mut Check,
) {
    let mut over_cap = 0;
    for entry in class_a(graph) {
        if over_cap > 0 {
            for reason in entry.reasons() {
                result.count_match(reason);
            }
            over_cap += 1;
            continue;
        }
        let matched = match read(entry.file.index) {
            Read::Text(text) => {
                result.reread_bytes = result.reread_bytes.saturating_add(text.len());
                if result.reread_bytes > limits.reread_bytes {
                    over_cap = 1;
                    true
                } else {
                    let mut remaining = limits.candidates_per_file;
                    let matched = file_matches(matcher, &text, &mut remaining);
                    let seen =
                        limits.candidates_per_file - remaining + usize::from(matched.is_err());
                    result.max_candidates_per_file = result.max_candidates_per_file.max(seen);
                    match matched {
                        Ok(matched) => matched,
                        Err(CandidateCap) => {
                            result.candidate_cap_files += 1;
                            true
                        }
                    }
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
            for reason in entry.reasons() {
                result.count_match(reason);
            }
        }
    }
    if over_cap > 0 {
        result.stop = Some((Stop::ActualByteCap, over_cap));
    }
}

#[cfg(test)]
#[path = "complete_tests.rs"]
mod tests;
