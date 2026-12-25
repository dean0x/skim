//! Count the tokens of many joined texts that share the same long lines.
//!
//! The budget fill counts the joined answer again for each body that it tries.
//! The tokenizer needs quadratic time for one long unbroken run, so this
//! counter counts a long line one time and adds the stored number after that.
//!
//! # Why the sum is exact
//!
//! cl100k first splits a text into pieces, and no merge crosses a piece. A piece
//! goes past a newline only through a run of white space that has one more line
//! end in it. [`parts`] cuts only where no such run follows, so the pieces of the
//! parts are the pieces of the whole text.

use std::cell::RefCell;
use std::collections::HashMap;

use rayon::prelude::*;

use super::scan::pool_threads;

/// A shorter part is fast to count, so it is not stored.
const MIN_STORED_BYTES: usize = 256;

/// The two counts that the budget needs. They differ only if the sum over the
/// parts of a text is not exact.
pub(super) trait TokenCount {
    /// The count for a trial.
    fn trial(&self, text: &str) -> usize;

    /// The count of the whole text, for an answer that prints.
    fn whole(&self, text: &str) -> usize;
}

impl<F: Fn(&str) -> usize> TokenCount for F {
    fn trial(&self, text: &str) -> usize {
        self(text)
    }

    fn whole(&self, text: &str) -> usize {
        self(text)
    }
}

/// Counts each long part one time.
pub(super) struct PartCounter<'a, F> {
    count: F,
    /// The long parts of these texts are counted together before the first trial.
    expected: Vec<&'a str>,
    /// `None` before the first trial.
    stored: RefCell<Option<HashMap<String, usize>>>,
}

impl<'a, F: Fn(&str) -> usize + Sync> PartCounter<'a, F> {
    pub(super) fn new(expected: Vec<&'a str>, count: F) -> Self {
        Self {
            count,
            expected,
            stored: RefCell::new(None),
        }
    }

    /// Count the long parts of the expected texts on a bounded pool.
    fn count_expected(&self) -> HashMap<String, usize> {
        let mut long: Vec<&str> = self
            .expected
            .iter()
            .flat_map(|text| parts(text))
            .filter(|part| part.len() >= MIN_STORED_BYTES)
            .collect();
        long.sort_unstable();
        long.dedup();
        let tokens = &self.count;
        let count = |part: &&str| ((*part).to_owned(), tokens(part));
        let available = std::thread::available_parallelism().map_or(1, usize::from);
        let threads = pool_threads(available).min(long.len());
        if threads > 1
            && let Ok(pool) = rayon::ThreadPoolBuilder::new().num_threads(threads).build()
        {
            return pool.install(|| long.par_iter().map(count).collect());
        }
        long.iter().map(count).collect()
    }
}

impl<F: Fn(&str) -> usize + Sync> TokenCount for PartCounter<'_, F> {
    fn trial(&self, text: &str) -> usize {
        let mut stored = self.stored.borrow_mut();
        let stored = stored.get_or_insert_with(|| self.count_expected());
        let mut total = 0;
        let mut short_start = 0;
        let mut end = 0;
        for part in parts(text) {
            let start = end;
            end += part.len();
            if part.len() < MIN_STORED_BYTES {
                continue;
            }
            if short_start < start {
                total += (self.count)(&text[short_start..start]);
            }
            short_start = end;
            total += match stored.get(part) {
                Some(&count) => count,
                None => {
                    let count = (self.count)(part);
                    stored.insert(part.to_owned(), count);
                    count
                }
            };
        }
        if short_start < text.len() {
            total += (self.count)(&text[short_start..]);
        }
        total
    }

    fn whole(&self, text: &str) -> usize {
        (self.count)(text)
    }
}

/// Split `text` after each newline that no tokenizer piece can cross.
fn parts(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let end = rest
            .match_indices('\n')
            .map(|(at, _)| at + 1)
            .find(|&at| !starts_with_blank_line(&rest[at..]))
            .unwrap_or(rest.len());
        let (part, tail) = rest.split_at(end);
        rest = tail;
        Some(part)
    })
}

/// Whether the white space at the start of `text` has a line end in it.
fn starts_with_blank_line(text: &str) -> bool {
    text.chars()
        .find(|c| matches!(c, '\r' | '\n') || !c.is_whitespace())
        .is_some_and(|c| matches!(c, '\r' | '\n'))
}

#[cfg(test)]
#[path = "token_parts_tests.rs"]
mod tests;
