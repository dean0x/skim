//! Shared names for extraction, the walk and completeness.

use super::build::Name;
use crate::cmd::search::args::UsageError;
use crate::cmd::search::scan::MAX_NAME_BYTES;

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

    pub(super) fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(Name::as_str)
    }

    pub(super) fn contains(&self, name: &str) -> bool {
        self.0
            .binary_search_by(|seed| seed.as_str().cmp(name))
            .is_ok()
    }
}

#[cfg(test)]
#[path = "seeds_tests.rs"]
mod tests;
