//! The hash of the word table. `build.rs` includes this file too, so the build
//! that fills the table and the lookup that reads it can not differ.

/// Slots of the table: a power of two, and more than two for each word, so a
/// lookup of an absent word soon finds an empty slot.
pub const SLOT_COUNT: usize = 1 << 18;

/// The first slot to look at for `word` (FNV-1a). The next ones follow in order.
pub fn first_slot(word: &[u8]) -> usize {
    let hash = word.iter().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(*byte)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    // The mask makes the value smaller than SLOT_COUNT, so the cast loses nothing.
    ((hash ^ (hash >> 32)) & (SLOT_COUNT as u64 - 1)) as usize
}
