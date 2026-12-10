//! Shared names for extraction, the walk and completeness.

use super::build::Name;

/// Sorted, distinct, bounded names. The walk takes ownership after the build.
pub(super) struct SeedSet(Vec<Name>);

impl SeedSet {
    #[cfg_attr(not(test), expect(dead_code, reason = "read in C6 and C7"))]
    pub(super) fn name(name: Name) -> Self {
        Self(vec![name])
    }

    pub(super) fn contains(&self, name: &str) -> bool {
        self.0
            .binary_search_by(|seed| seed.as_str().cmp(name))
            .is_ok()
    }
}
