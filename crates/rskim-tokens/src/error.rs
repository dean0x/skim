//! Error types for `rskim-tokens`.

use thiserror::Error;

/// Errors that can occur during counter construction.
///
/// Note: the BPE counters embed their word lists at compile time. At runtime,
/// `cl100k_base` compiles a constant regex, and `tiktoken-rs` decodes a bundled
/// asset for `o200k_base`. Both are known to be valid. This means
/// [`TokenError::TiktokenInit`] is practically unreachable at runtime, but is
/// surfaced as `Err` so callers never see a panic (constraint 4 / AC10).
///
/// This enum is `#[non_exhaustive]` — new error variants may be added in future
/// releases without a SemVer break (required before crates.io publish, #324).
#[non_exhaustive]
#[derive(Debug, Error)]
pub enum TokenError {
    /// Failed to initialise a BPE counter.
    ///
    /// It is surfaced here to satisfy the no-panic contract (AC10).
    #[error("tiktoken initialisation failed for {encoding}: {source}")]
    TiktokenInit {
        /// Human-readable encoding name (e.g. "cl100k_base").
        encoding: &'static str,
        /// The cause.
        #[source]
        source: anyhow::Error,
    },

    /// The `ANTHROPIC_API_KEY` environment variable is not set or is empty.
    ///
    /// Only reachable when the `net-anthropic` feature is enabled — the key is
    /// only checked when constructing [`crate::net::AnthropicNetworkCounter`].
    #[cfg(feature = "net-anthropic")]
    #[error("ANTHROPIC_API_KEY is not set")]
    MissingApiKey,

    /// Network request failed (timeout, connection refused, non-2xx response).
    ///
    /// Only reachable when the `net-anthropic` feature is enabled.
    #[cfg(feature = "net-anthropic")]
    #[error("network request failed: {0}")]
    NetworkRequest(String),

    /// The Anthropic API returned an unexpected response body.
    ///
    /// Only reachable when the `net-anthropic` feature is enabled.
    #[cfg(feature = "net-anthropic")]
    #[error("unexpected API response: {0}")]
    ApiResponse(String),
}
