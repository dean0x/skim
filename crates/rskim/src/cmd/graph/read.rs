//! Own the graph universe and all reads of its source files.

use std::path::Path;

use rskim_core::Language;

use super::super::search::args::UsageError;
use super::super::search::gitdir::{RootRules, RootWords, resolve_scan_root};
use super::super::search::roles::has_call_grammar;
use super::super::search::universe::{
    Candidate, Containment, LeftOut, LeftOutCounts, Read, list_universe_with,
};

const GRAPH_ROOT_WORDS: RootWords = RootWords {
    refusal: "refusing to graph / implicitly; pass --root /",
    implicit_lead: "graphing",
    not_owned: "the graph does not go above",
    ceiling_reads: "the graph reads the first",
    skipped: "are not included in the graph",
};

/// Keep candidate indices stable for the build and subsequent checks of its files.
#[derive(Debug)]
pub(super) struct GraphSource {
    code: Vec<Candidate>,
    containment: Containment,
    pub(super) notice: Option<String>,
    pub(super) candidates: usize,
    pub(super) not_code: usize,
    pub(super) left_out: LeftOutCounts,
}

impl GraphSource {
    pub(super) fn open(
        explicit: Option<&Path>,
        pool: &rayon::ThreadPool,
    ) -> Result<Self, UsageError> {
        let cwd = std::env::current_dir()
            .and_then(|dir| dir.canonicalize())
            .map_err(|error| UsageError::new(format!("cannot read the current folder: {error}")))?;
        Self::open_at(explicit, &cwd, &RootRules::from_env(), pool)
    }

    fn open_at(
        explicit: Option<&Path>,
        cwd: &Path,
        rules: &RootRules,
        pool: &rayon::ThreadPool,
    ) -> Result<Self, UsageError> {
        let root = resolve_scan_root(explicit, cwd, rules, &GRAPH_ROOT_WORDS)?;
        let mut listing = list_universe_with(&root.path, rules)
            .map_err(|error| UsageError::new(error.to_string()))?;
        let candidates = listing.candidates.len();
        // Use the extension only. A shebang does not admit a file.
        listing
            .candidates
            .retain(|candidate| Language::from_path(&candidate.rel).is_some_and(has_call_grammar));
        let containment =
            Containment::new(&root.path, &listing.candidates, pool).map_err(|error| {
                UsageError::new(format!("cannot open root {:?}: {error}", root.path))
            })?;
        Ok(Self {
            not_code: candidates - listing.candidates.len(),
            code: listing.candidates,
            containment,
            notice: root.notice,
            candidates,
            left_out: listing.left_out,
        })
    }

    pub(super) fn paths(&self) -> Vec<&Path> {
        self.code
            .iter()
            .map(|candidate| candidate.rel.as_path())
            .collect()
    }

    pub(super) fn read(&self, index: usize) -> Read {
        match self.code.get(index) {
            Some(candidate) => self.containment.read(candidate),
            None => Read::LeftOut(LeftOut::Unreadable),
        }
    }
}

#[cfg(test)]
#[path = "read_tests.rs"]
mod tests;
