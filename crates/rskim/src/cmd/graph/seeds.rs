//! Shared names for extraction, the walk and completeness.

use rskim_core::Language;

use super::build::{Name, Stamp};
use super::debug_line;
use super::read::{GraphSource, TargetMiss};
use crate::cmd::search::args::UsageError;
use crate::cmd::search::roles::{Labels, Unlabelled};
use crate::cmd::search::scan::{MAX_NAME_BYTES, PER_FILE_PARSE_CAP};
use crate::cmd::search::universe::Read;

// Twice the largest PATH seed demand (301), rounded up to the next power of two.
pub(super) const MAX_SEEDS: usize = 1_024;

/// Sorted, distinct, bounded names. The walk takes ownership after the build.
pub(super) struct SeedSet(Vec<Name>);

impl SeedSet {
    pub(super) fn name(name: Name) -> Self {
        Self(vec![name])
    }

    /// A query must keep its seed even when no graph key matches it.
    #[must_use = "an invalid query must not run without a seed"]
    pub(super) fn from_query(name: &str) -> Result<Self, UsageError> {
        Name::new(name, MAX_NAME_BYTES)
            .map(Self::name)
            .ok_or_else(|| UsageError::new(format!("NAME exceeds the {MAX_NAME_BYTES}-byte limit")))
    }

    fn select(mut names: Vec<Name>, limit: usize) -> (Self, SeedLoss) {
        names.sort_unstable();
        names.dedup();
        let demand = names.len();
        names.truncate(limit);
        let kept = names.len();
        (
            Self(names),
            SeedLoss {
                demand,
                kept,
                cut: demand - kept,
                ..SeedLoss::default()
            },
        )
    }

    pub(super) fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(Name::as_str)
    }

    pub(super) fn contains(&self, name: &str) -> bool {
        self.0
            .binary_search_by(|seed| seed.as_str().cmp(name))
            .is_ok()
    }
}

/// A successful read and parse, with a stamp for comparison against later reads.
/// The stamp length is the separate `seed_bytes` cost, not a graph parse job.
#[derive(Debug)]
pub(super) struct SeedScan {
    pub(super) stamp: Stamp,
    /// Reported with the answer. It is not a seed loss, so `complete` does not use it.
    pub(super) unread_macros: usize,
    names: Vec<Name>,
    long: usize,
    truncated: bool,
    syntax_error: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SeedScanState {
    Verified,
    Partial,
}

impl SeedScanState {
    pub(super) fn key(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Partial => "partial",
        }
    }
}

#[derive(Default)]
pub(super) struct SeedLoss {
    pub(super) demand: usize,
    pub(super) kept: usize,
    pub(super) cut: usize,
    pub(super) long: usize,
    pub(super) truncated: bool,
    pub(super) syntax_error: bool,
    pub(super) target_changed: bool,
}

impl SeedLoss {
    pub(super) fn has_loss(&self) -> bool {
        self.cut != 0 || self.scan_state() == SeedScanState::Partial || self.target_changed
    }

    /// Describe the scan alone. The seed cut and later graph reads can add loss.
    pub(super) fn scan_state(&self) -> SeedScanState {
        if self.truncated || self.syntax_error || self.long != 0 {
            SeedScanState::Partial
        } else {
            SeedScanState::Verified
        }
    }
}

impl SeedScan {
    /// Consume the scan to make the one set used for extraction and the walk.
    #[must_use]
    pub(super) fn select(self) -> (SeedSet, SeedLoss) {
        let (set, counts) = SeedSet::select(self.names, MAX_SEEDS);
        let loss = SeedLoss {
            long: self.long,
            truncated: self.truncated,
            syntax_error: self.syntax_error,
            ..counts
        };
        debug_line(|| {
            let state = loss.scan_state().key();
            format!(
                "seed_bytes={} seed_demand={} seed_kept={} seed_cut={} seed_long={} seed_scan_state={state}",
                self.stamp.len, loss.demand, loss.kept, loss.cut, loss.long,
            )
        });
        (set, loss)
    }
}

/// Read a listed code candidate and keep only bounded names and scan evidence.
pub(super) fn seeds(source: &GraphSource, index: usize) -> Result<SeedScan, TargetMiss> {
    let path = source.path(index).ok_or(TargetMiss::NotInUniverse)?;
    let text = match source.read(index) {
        Read::Text(text) => text,
        Read::LeftOut(reason) => return Err(TargetMiss::Read(reason)),
    };
    if text.len() > PER_FILE_PARSE_CAP {
        return Err(TargetMiss::Parse(Unlabelled::ParseCap));
    }
    let lang = Language::from_path(path).ok_or(TargetMiss::NotCode)?;
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default();
    let scan = Labels::seed_scan(&text, lang, ext).map_err(TargetMiss::Parse)?;
    let mut long = 0;
    let names = scan
        .names
        .into_iter()
        .filter_map(|name| match Name::new(&name, MAX_NAME_BYTES) {
            Some(name) => Some(name),
            None => {
                long += 1;
                None
            }
        })
        .collect();
    Ok(SeedScan {
        stamp: Stamp::of(&text),
        unread_macros: scan.unread_macros,
        names,
        long,
        truncated: scan.truncated,
        syntax_error: scan.syntax_error,
    })
}

#[cfg(test)]
#[path = "seeds_tests.rs"]
mod tests;
