//! Token counter types.
//!
//! Each counter is constructed once and may be used from multiple threads
//! (`Send + Sync` — statically asserted in tests). Counting is **infallible**
//! (`fn count(&self, text: &str) -> usize`), while construction may return
//! `Err` for the BPE encodings. This is practically unreachable at runtime: the
//! word lists and the regex are constant.
//!
//! # Thread safety
//!
//! The `cl100k_base` counter reads static tables and holds one regex, which is
//! `Send + Sync`. The `o200k_base` counter is the `CoreBPE` of `tiktoken-rs`: it
//! has a regex for each of 128 thread slots, and threads that share a slot only
//! read it.
//!
//! # Usage
//!
//! ```
//! use rskim_tokens::{Encoding, Counter};
//!
//! let counter = Counter::new(Encoding::Cl100k)?;
//! let n = counter.count("Hello, world!");
//! assert!(n > 0);
//!
//! // Closure adapter for rskim_core::truncate_to_token_budget
//! let f = counter.as_closure();
//! let n2 = f("Hello, world!");
//! assert_eq!(n, n2);
//! # Ok::<(), rskim_tokens::TokenError>(())
//! ```

use tiktoken_rs::CoreBPE;

use crate::{
    Encoding, Result, TokenError, anthropic_offline::count_anthropic_offline, cl100k::Cl100k,
    heuristic::count_heuristic,
};

/// A constructed token counter that owns a single [`Encoding`].
///
/// Use [`Counter::new`] to construct. Construction
/// returns `Result<Counter, TokenError>` and is the only fallible step.
/// Once built, [`Counter::count`] is infallible.
///
/// # One counter, one encoding
///
/// A `Counter` owns exactly one encoding. Comparing counts from two sides
/// of a before/after check through the same `Counter` instance is the natural
/// pattern; mixing encodings requires constructing two separate `Counter`
/// instances — awkward by design (constraint 8, AC1).
pub struct Counter {
    inner: CounterInner,
}

/// Internal representation of the counting strategy.
enum CounterInner {
    /// `cl100k_base`, from the table in the program file.
    Cl100k(Cl100k),
    /// `o200k_base`, from `tiktoken-rs`.
    O200k(CoreBPE),
    /// Anthropic offline approximation: a factor on the `cl100k_base` count.
    AnthropicOffline(Cl100k),
    /// Byte-length heuristic (no BPE needed).
    Heuristic,
}

/// Put the name of the encoding on an error of its construction.
///
/// It is also the **fault-injection seam for AC10**: an `Err` here exercises the
/// `TokenError::TiktokenInit` arm that the embedded word lists never reach in
/// practice (see `counter_tests::named_error_carries_the_encoding`).
fn name_error<T>(
    encoding: &'static str,
    result: std::result::Result<T, anyhow::Error>,
) -> Result<T> {
    result.map_err(|source| TokenError::TiktokenInit { encoding, source })
}

impl Counter {
    /// Construct a counter for the given [`Encoding`].
    ///
    /// The BPE encoder is validated eagerly at construction time so callers
    /// receive `Err` before any counting attempt (satisfies AC10 no-panic
    /// invariant).
    ///
    /// # Errors
    ///
    /// Returns [`TokenError::TiktokenInit`] if the regex of `cl100k_base` does not
    /// compile, or if `tiktoken-rs` can not decode its `o200k_base` list. Both are
    /// constant, so this is practically unreachable at runtime.
    pub fn new(encoding: Encoding) -> Result<Self> {
        let inner = match encoding {
            Encoding::Cl100k => CounterInner::Cl100k(name_error("cl100k_base", Cl100k::new())?),
            Encoding::O200k => {
                CounterInner::O200k(name_error("o200k_base", tiktoken_rs::o200k_base())?)
            }
            // AnthropicOffline delegates to cl100k counts internally.
            Encoding::AnthropicOffline => CounterInner::AnthropicOffline(name_error(
                "cl100k_base (for AnthropicOffline)",
                Cl100k::new(),
            )?),
            Encoding::Heuristic => CounterInner::Heuristic,
        };
        Ok(Self { inner })
    }

    /// Count the tokens in `text` using this counter's encoding.
    ///
    /// This method is **infallible** — it never returns `Err` and never panics.
    /// The BPE encodings count as `encode_with_special_tokens` of `tiktoken-rs`
    /// does (constraint 13 / AC3).
    ///
    /// # Special tokens
    ///
    /// Special tokens such as `<|endoftext|>` are counted as single tokens
    /// (not tokenized as plain text), matching the legacy `tokens.rs` behaviour.
    #[must_use]
    pub fn count(&self, text: &str) -> usize {
        match &self.inner {
            CounterInner::Cl100k(cl100k) => cl100k.count(text),
            CounterInner::O200k(bpe) => bpe.encode_with_special_tokens(text).len(),
            CounterInner::AnthropicOffline(cl100k) => count_anthropic_offline(cl100k.count(text)),
            CounterInner::Heuristic => count_heuristic(text),
        }
    }

    /// Return a closure adapter that satisfies `Fn(&str) -> usize`.
    ///
    /// The returned closure borrows `self` and is suitable for use with
    /// `rskim_core::truncate_to_token_budget` (AC2).
    ///
    /// # Examples
    ///
    /// ```
    /// use rskim_tokens::{Encoding, Counter};
    ///
    /// let counter = Counter::new(Encoding::Cl100k)?;
    /// let closure = counter.as_closure();
    /// let n = closure("Hello, world!");
    /// assert!(n > 0);
    /// # Ok::<(), rskim_tokens::TokenError>(())
    /// ```
    pub fn as_closure(&self) -> impl Fn(&str) -> usize + '_ {
        move |text| self.count(text)
    }

    /// Construct an infallible byte-length heuristic counter.
    ///
    /// This constructor never fails and requires no embedded vocabulary.
    /// Use it as a guaranteed fallback when tiktoken initialisation is
    /// unavailable (e.g. the `Cl100k`/`O200k` arms of `Counter::new` return
    /// `Err` on a corrupted build). Satisfies the no-panic requirement of
    /// AC10: callers can use this instead of `unreachable!()` or `unwrap()`.
    ///
    /// # Examples
    ///
    /// ```
    /// use rskim_tokens::{Counter, Encoding};
    ///
    /// let counter = Counter::heuristic();
    /// assert_eq!(counter.encoding(), Encoding::Heuristic);
    /// // Byte-length heuristic: "hello" is 5 bytes
    /// assert_eq!(counter.count("hello"), 5);
    /// ```
    #[must_use]
    pub fn heuristic() -> Self {
        Self {
            inner: CounterInner::Heuristic,
        }
    }

    /// Return the [`Encoding`] this counter was constructed for.
    #[must_use]
    pub fn encoding(&self) -> Encoding {
        match &self.inner {
            CounterInner::Cl100k(_) => Encoding::Cl100k,
            CounterInner::O200k(_) => Encoding::O200k,
            CounterInner::AnthropicOffline(_) => Encoding::AnthropicOffline,
            CounterInner::Heuristic => Encoding::Heuristic,
        }
    }
}

// Counter is Send + Sync *automatically* (auto-derived by the compiler):
// - Cl100k holds a Regex, and CoreBPE is Send + Sync.
// - CounterInner::Heuristic carries no data.
//
// We deliberately do NOT hand-write `unsafe impl Send/Sync` here: doing so would
// suppress the compiler's auto-trait check and could silently mask a genuine data
// race if a future field were not thread-safe. The static assertions in
// tests/integration.rs (`assert_impl_all!(Counter: Send, Sync)`) verify the
// auto-derived bounds hold at compile time (AC11).

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod counter_tests {
    use super::*;

    #[test]
    fn counter_new_ok_for_all_encodings() {
        for encoding in [
            Encoding::Cl100k,
            Encoding::O200k,
            Encoding::AnthropicOffline,
            Encoding::Heuristic,
        ] {
            assert!(
                Counter::new(encoding).is_ok(),
                "Counter::new({encoding:?}) must return Ok"
            );
        }
    }

    /// AC10: the `TokenError::TiktokenInit` Err arm is **exercised**, not merely
    /// asserted to exist. The embedded vocab never fails in practice, so we inject
    /// a failure through `name_error` (the same translation `Counter::new` uses) and
    /// confirm it produces a `TiktokenInit` error carrying the encoding name.
    #[test]
    #[allow(unreachable_patterns)] // see the feature-gating note on the match's catch-all arm
    fn named_error_carries_the_encoding() {
        let injected = name_error::<CoreBPE>(
            "cl100k_base",
            Err(anyhow::anyhow!("simulated embedded-vocab decode failure")),
        );
        match injected {
            Err(TokenError::TiktokenInit { encoding, source }) => {
                assert_eq!(encoding, "cl100k_base");
                assert!(
                    source.to_string().contains("simulated"),
                    "source error must be propagated, got: {source}"
                );
            }
            // CoreBPE has no Debug impl, so describe the unexpected arm by hand.
            // The `Err(other)` arm is unreachable under default features (only
            // `TiktokenInit` exists) but required for exhaustiveness under
            // `--all-features`, where `TokenError`'s net-anthropic-gated variants
            // (`MissingApiKey`/`NetworkRequest`/`ApiResponse`) appear.
            Err(other) => panic!("expected TiktokenInit Err, got a different error: {other}"),
            Ok(_) => panic!("expected Err, got Ok(CoreBPE)"),
        }
    }
}
