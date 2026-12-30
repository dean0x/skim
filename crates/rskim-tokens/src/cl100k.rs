//! Counts `cl100k_base` tokens from a table that is ready in the program file.
//!
//! The counts are the same as those of `encode_with_special_tokens` in
//! `tiktoken-rs`; `tests/cl100k_same_counts.rs` compares the two. That crate
//! decodes 100,256 words and builds three maps at each start, about 32 ms, and
//! skim is a new process for each command. The other crates need 9 to 16 ms to
//! start (`tiktoken` 5.9, `bpe-openai` 0.3). Here only the regex is made at start.
//!
//! `build.rs` makes the table from the word list in `vocab/`.

use std::{cmp::Reverse, collections::BinaryHeap};

use regex::Regex;

use crate::word_hash::{SLOT_COUNT, first_slot};

include!(concat!(env!("OUT_DIR"), "/limits.rs"));

static WORDS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/words.bin"));
static ENDS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/ends.bin"));
static SLOTS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/slots.bin"));

/// The rule of `cl100k_base` that cuts a text into pieces. No token spans two pieces.
///
/// The published rule has `\s+(?!\S)` before the last `\s+`. An engine with
/// look-ahead steps back through the text and gives up on a run of 1 MB, so
/// [`next_piece`] does that part.
const PIECES: &str = r"(?i:'s|'t|'re|'ve|'m|'ll|'d)|[^\r\n\p{L}\p{N}]?\p{L}+|\p{N}{1,3}| ?[^\s\p{L}\p{N}]+[\r\n]*|\s*[\r\n]+|\s+";

/// What each special token starts with.
const SPECIAL_START: &str = "<|";

/// Each of these is one token, also if it is part of the text.
const SPECIAL: [&str; 5] = [
    "<|endoftext|>",
    "<|fim_prefix|>",
    "<|fim_middle|>",
    "<|fim_suffix|>",
    "<|endofprompt|>",
];

/// The `cl100k_base` counter.
pub(crate) struct Cl100k {
    pieces: Regex,
}

impl Cl100k {
    /// Make the counter. It fails only if [`PIECES`] is not a valid regex.
    pub(crate) fn new() -> Result<Self, anyhow::Error> {
        Ok(Self {
            pieces: Regex::new(PIECES)?,
        })
    }

    /// Count the tokens of `text`.
    pub(crate) fn count(&self, mut text: &str) -> usize {
        let mut tokens = 0;
        while let Some((start, len)) = first_special(text) {
            tokens += self.count_ordinary(&text[..start]) + 1;
            text = &text[start + len..];
        }
        tokens + self.count_ordinary(text)
    }

    /// Count a text that has no special token.
    fn count_ordinary(&self, text: &str) -> usize {
        let mut tokens = 0;
        let mut start = 0;
        while let Some(piece) = self.next_piece(text, start) {
            tokens += count_piece(piece.as_bytes());
            start += piece.len();
        }
        tokens
    }

    /// The piece that starts at `start`. Each character is part of a piece, so the
    /// pieces have no gap between them. `None` at the end of the text.
    fn next_piece<'t>(&self, text: &'t str, start: usize) -> Option<&'t str> {
        let piece = &text[self.pieces.find_at(text, start)?.range()];
        // Only the last alternative gives a piece that ends with a space and not
        // with a line end. Its last space goes to the word that follows.
        let mut chars = piece.chars();
        let ends_with_space = chars
            .next_back()
            .is_some_and(|last| last.is_whitespace() && !matches!(last, '\r' | '\n'));
        let shorter = chars.as_str();
        let word_follows = start + piece.len() < text.len();
        Some(if ends_with_space && word_follows && !shorter.is_empty() {
            shorter
        } else {
            piece
        })
    }
}

/// The start and the length of the first special token in `text`.
fn first_special(text: &str) -> Option<(usize, usize)> {
    text.match_indices(SPECIAL_START).find_map(|(start, _)| {
        SPECIAL
            .iter()
            .find(|special| text[start..].starts_with(**special))
            .map(|special| (start, special.len()))
    })
}

/// Count the tokens of one piece: join the two neighbours that make the word with
/// the lowest rank, the left ones first, until no two neighbours make a word.
///
/// A heap keeps the time near-linear for a long piece, such as 1 MB of one letter.
fn count_piece(piece: &[u8]) -> usize {
    if rank(piece).is_some() {
        return 1;
    }
    /// Marks a part that is joined to the part on its left. It is larger than each index.
    const JOINED: usize = usize::MAX;
    let len = piece.len();
    // A part has the index of its first byte. `end[i]` is the end of part `i`, and so
    // the index of the next part; `before[i]` is the index of the part on its left.
    let mut end: Vec<usize> = (1..=len).collect();
    let mut before: Vec<usize> = (0..len).map(|i| i.saturating_sub(1)).collect();
    let mut joins: BinaryHeap<_> = (2..=len)
        .filter_map(|to| Some(Reverse((rank(&piece[to - 2..to])?, to - 2, to))))
        .collect();

    let mut parts = len;
    // Each turn removes one entry, and a join adds at most two, so the loop ends.
    while let Some(Reverse((_, left, to))) = joins.pop() {
        let right = end[left];
        // An entry is out of date if one of its two parts changed after the push.
        if right >= to || end[right] != to {
            continue;
        }
        end[left] = to;
        end[right] = JOINED;
        parts -= 1;
        if to < len {
            before[to] = left;
            joins.extend(rank(&piece[left..end[to]]).map(|r| Reverse((r, left, end[to]))));
        }
        if left > 0 {
            let from = before[left];
            joins.extend(rank(&piece[from..to]).map(|r| Reverse((r, from, to))));
        }
    }
    parts
}

/// The rank of `word`, or `None` if it is not in the word list.
fn rank(word: &[u8]) -> Option<u32> {
    if word.len() > LONGEST_WORD {
        return None;
    }
    let first = first_slot(word);
    // Most slots are empty, so this ends after a few steps.
    (first..SLOT_COUNT)
        .chain(0..first)
        .map(|slot| number(SLOTS, slot))
        .take_while(|entry| *entry != 0)
        .map(|entry| entry - 1)
        .find(|rank| word_of(*rank as usize) == word)
}

/// The bytes of the word with this rank.
fn word_of(rank: usize) -> &'static [u8] {
    let start = rank.checked_sub(1).map_or(0, |before| number(ENDS, before));
    &WORDS[start as usize..number(ENDS, rank) as usize]
}

/// The number at `index` of a table of little-endian `u32` values.
fn number(table: &[u8], index: usize) -> u32 {
    let at = index * 4;
    u32::from_le_bytes([table[at], table[at + 1], table[at + 2], table[at + 3]])
}
