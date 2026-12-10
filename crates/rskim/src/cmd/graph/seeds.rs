//! Shared names for extraction, the walk and completeness.

use super::build::Name;
use crate::cmd::search::scan::MAX_NAME_BYTES;

/// Sorted, distinct, bounded names. The walk takes ownership after the build.
pub(super) struct SeedSet(Vec<Name>);

impl SeedSet {
    pub(super) fn name(name: Name) -> Self {
        Self(vec![name])
    }

    /// The legacy walk entry points take a name that the grammar already checks.
    pub(super) fn from_query(name: &str) -> Self {
        Name::new(name, MAX_NAME_BYTES).map_or_else(|| Self(Vec::new()), Self::name)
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
