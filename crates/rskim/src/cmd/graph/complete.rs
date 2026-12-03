//! Check for possible calls in admitted files whose graph can be incomplete.

use std::collections::BTreeMap;

use super::build::{FileStamp, GRAPH_PARSE_BUDGET_BYTES, Graph};
use super::walk::Walk;
use crate::cmd::search::matcher::{CaseMode, Matcher, MatcherError, MatcherSpec, PatternKind};
use crate::cmd::search::universe::{LeftOut, Read};

const MAX_PATTERN_BYTES: usize = 4 * 1024 * 1024;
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
}

impl Check {
    pub(super) fn notice(&self) -> Option<String> {
        self.stop.map(|(stop, files)| {
            format!(
                "class A {}: {files} files count as matches",
                stop.description()
            )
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
/// Escape each name before counting it. Keep the exact total even after the
/// pattern can no longer fit, but do not retain its excess text.
fn pattern(walk: &Walk<'_>, limit: usize) -> (String, usize) {
    let mut pattern = String::new();
    let mut bytes = 0;
    let names = walk
        .expanded_names
        .iter()
        .map(|name| name.as_str())
        .filter(|name| *name != walk.seed);
    for (index, name) in std::iter::once(walk.seed).chain(names).enumerate() {
        let escaped = regex::escape(name);
        let separator = index > 0;
        bytes += escaped.len() + usize::from(separator);
        if bytes <= limit {
            if separator {
                pattern.push('|');
            }
            pattern.push_str(&escaped);
        }
    }
    (pattern, bytes)
}

/// Re-read a file through the same read owner as the build. The injected
/// reader returns no source text on a failed or refused read.
pub(super) fn check(
    graph: &Graph,
    walk: &Walk<'_>,
    limits: Limits,
    read: impl FnMut(usize) -> Read,
) -> Check {
    check_with(graph, walk, limits, read, Matcher::new)
}

fn check_with(
    graph: &Graph,
    walk: &Walk<'_>,
    limits: Limits,
    read: impl FnMut(usize) -> Read,
    compile: impl FnOnce(MatcherSpec<'_>) -> Result<Matcher, MatcherError>,
) -> Check {
    let mut result = Check {
        complete: !walk.cut(),
        rows: BTreeMap::new(),
        pattern_bytes: 0,
        reread_bytes: 0,
        stop: None,
        read_failed: 0,
        now_left_out: 0,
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
    let (pattern, bytes) = pattern(walk, limits.pattern_bytes);
    result.pattern_bytes = bytes;
    if bytes > limits.pattern_bytes {
        result.count_all(Stop::PatternCap);
        return result;
    }
    let Ok(matcher) = compile(MatcherSpec {
        pattern: &pattern,
        kind: PatternKind::Regex,
        case: CaseMode::Sensitive,
        word: true,
    }) else {
        // Never expose the pattern or details from MatcherError in a notice.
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
    matcher: &Matcher,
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
                    text.lines().any(|line| matcher.is_match(line))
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
