//! Own the graph universe and all reads of its source files.

use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use rskim_core::Language;

use super::super::search::args::UsageError;
use super::super::search::gitdir::{RootRules, RootWords, resolve_scan_root};
use super::super::search::roles::{Unlabelled, has_call_grammar};
use super::super::search::scan::{LINE_WIDTH_CAP, clip_line, digest};
use super::super::search::universe::{
    Candidate, Containment, LeftOut, LeftOutCounts, Read, list_universe_with,
};
use super::build::Stamp;
use crate::debug::is_debug_enabled;
use crate::output::quote_path;

const GRAPH_ROOT_WORDS: RootWords = RootWords {
    refusal: "refusing to read / implicitly for a graph; pass --root /",
    implicit_lead: "the graph reads",
    not_owned: "the graph does not go above",
    ceiling_reads: "the graph reads the first",
    skipped: "are not read",
    show_path: quote_path,
};

/// Keep candidate indices stable for the build and subsequent checks of its files.
#[derive(Debug)]
pub(super) struct GraphSource {
    code: Vec<Candidate>,
    // Keep only the listed paths so a target can distinguish a non-code file
    // from a folder or an absent file without probing the path.
    non_code: Vec<PathBuf>,
    containment: Containment,
    pub(super) notice: Option<String>,
    pub(super) candidates: usize,
    pub(super) not_code: usize,
    pub(super) left_out: LeftOutCounts,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum TargetMiss {
    PathTooLong,
    InvalidPath,
    NotCode,
    NotInUniverse,
    Read(LeftOut),
    Parse(Unlabelled),
}

const MAX_TARGET_PATH_BYTES: usize = 4_096;

impl TargetMiss {
    pub(super) fn usage_error(&self, arg: &str) -> UsageError {
        let reason = match self {
            Self::PathTooLong => format!("PATH exceeds the {MAX_TARGET_PATH_BYTES}-byte limit"),
            Self::InvalidPath => "invalid root-relative PATH".into(),
            Self::NotCode => "not a code candidate".into(),
            Self::NotInUniverse => "not in the graph universe".into(),
            Self::Read(reason) => format!("left out: {}", reason.key()),
            Self::Parse(reason) => format!("seed scan failed: {}", reason.key()),
        };
        UsageError::new(format!(
            "impact PATH {}: {reason}",
            quote_path(Path::new(arg))
        ))
    }
}

impl GraphSource {
    /// Match one listed spelling, with no filesystem operation on the argument.
    pub(super) fn target(&self, arg: &str) -> Result<usize, TargetMiss> {
        if arg.len() > MAX_TARGET_PATH_BYTES {
            return Err(TargetMiss::PathTooLong);
        }
        let path = Path::new(arg.strip_prefix("./").unwrap_or(arg));
        if arg.chars().any(char::is_control)
            || path.components().any(|component| {
                matches!(
                    component,
                    Component::Prefix(_) | Component::RootDir | Component::ParentDir
                )
            })
        {
            return Err(TargetMiss::InvalidPath);
        }
        // Path order ignores redundant separators and dots. Also require the
        // original bytes to match; the only accepted alias is one leading ./.
        if let Ok(index) = self
            .code
            .binary_search_by(|candidate| candidate.rel.as_path().cmp(path))
            && self.code[index].rel.as_os_str() == path.as_os_str()
        {
            return Ok(index);
        }
        if self
            .non_code
            .binary_search_by(|candidate| candidate.as_path().cmp(path))
            .is_ok_and(|index| self.non_code[index].as_os_str() == path.as_os_str())
        {
            return Err(TargetMiss::NotCode);
        }
        Err(TargetMiss::NotInUniverse)
    }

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
        let listing = list_universe_with(&root.path, rules)
            .map_err(|error| UsageError::new(error.to_string()))?;
        let candidates = listing.candidates.len();
        // Use the extension only. A shebang does not admit a file. Both
        // partitions keep the listing's path order.
        let mut code = listing.candidates;
        let non_code: Vec<_> = code
            .extract_if(.., |candidate| {
                !Language::from_path(&candidate.rel).is_some_and(has_call_grammar)
            })
            .map(|candidate| candidate.rel)
            .collect();
        let containment = Containment::new(&root.path, &code, pool).map_err(|error| {
            UsageError::new(format!(
                "cannot open root {}: {error}",
                quote_path(&root.path)
            ))
        })?;
        Ok(Self {
            not_code: non_code.len(),
            code,
            non_code,
            containment,
            notice: root.notice,
            candidates,
            left_out: listing.left_out,
        })
    }

    pub(super) fn path(&self, index: usize) -> Option<&Path> {
        self.code
            .get(index)
            .map(|candidate| candidate.rel.as_path())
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

/// Keep one contained, verified file at a time. The digest checks for change;
/// it does not prove that two reads held equal text.
pub(super) struct UsageRead<F> {
    read: F,
    file: Option<usize>,
    text: Option<String>,
    line: u32,
    start: usize,
    end: Option<usize>,
    elapsed: Option<Duration>,
}

impl<F: FnMut(usize) -> Read> UsageRead<F> {
    pub(super) fn new(read: F) -> Self {
        Self {
            read,
            file: None,
            text: None,
            line: 1,
            start: 0,
            end: None,
            elapsed: is_debug_enabled().then_some(Duration::ZERO),
        }
    }

    pub(super) fn elapsed(&self) -> Option<Duration> {
        self.elapsed
    }

    pub(super) fn holds(&self, file: usize) -> bool {
        self.file == Some(file)
    }

    pub(super) fn line(
        &mut self,
        file: usize,
        stamp: Option<Stamp>,
        line: u32,
    ) -> Option<(String, u32)> {
        let start = self.elapsed.is_some().then(Instant::now);
        let text = self.read_line(file, stamp, line);
        if let (Some(start), Some(elapsed)) = (start, &mut self.elapsed) {
            *elapsed += start.elapsed();
        }
        text
    }

    fn read_line(&mut self, file: usize, stamp: Option<Stamp>, line: u32) -> Option<(String, u32)> {
        if !self.holds(file) {
            self.text = stamp.and_then(|stamp| match (self.read)(file) {
                Read::Text(text) if text.len() == stamp.len && digest(&text) == stamp.digest => {
                    Some(text)
                }
                _ => None,
            });
            self.file = Some(file);
            self.line = 1;
            self.start = 0;
            self.end = None;
        }
        let text = self.text.as_deref()?;
        if line < self.line {
            self.line = 1;
            self.start = 0;
            self.end = None;
        }
        // Advance the cursor once across a run of lines in a file. Keep CR
        // inside the line; the shared clip owner handles a CRLF terminator.
        for _ in self.line..line {
            let end = self
                .end
                .take()
                .unwrap_or_else(|| line_end(text, self.start));
            if end == text.len() {
                return None;
            }
            self.start = end + 1;
            self.line += 1;
        }
        let end = *self.end.get_or_insert_with(|| line_end(text, self.start));
        (line != 0 && self.start < text.len())
            .then(|| clip_line(&text[self.start..end], LINE_WIDTH_CAP))
    }
}

fn line_end(text: &str, start: usize) -> usize {
    text[start..]
        .find('\n')
        .map_or(text.len(), |end| start + end)
}

#[cfg(test)]
#[path = "read_tests.rs"]
mod tests;
