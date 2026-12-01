//! Offline token measurements on capped child output.

use std::sync::OnceLock;

use anyhow::{Context, Result};
use tiktoken_rs::CoreBPE;

pub const ENCODING: &str = "cl100k_base";
pub const CRATE_VERSION: &str = "0.7.0";

/// One-based physical stdout lines retained at each token budget.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cuts {
    pub at_2000: usize,
    pub at_8000: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub struct TokenCounts {
    pub stdout: Cuts,
    pub stderr_tokens: usize,
}

static BPE: OnceLock<Result<CoreBPE>> = OnceLock::new();

/// Count capped capture streams. A parser must accept stdout before this call.
/// The stderr count is INFO only. Non-UTF-8 stderr uses replacement characters.
///
/// # Errors
/// Returns an error for invalid stdout UTF-8 or a failed counter load.
#[must_use = "counter initialization can fail"]
pub fn measure(stdout: &[u8], stderr: &[u8]) -> Result<TokenCounts> {
    let stdout = std::str::from_utf8(stdout).context("token counter needs UTF-8 stdout")?;
    let bpe = BPE
        .get_or_init(tiktoken_rs::cl100k_base)
        .as_ref()
        .map_err(|e| anyhow::anyhow!("initializing {ENCODING}: {e}"))?;
    // Copy the rule in crates/rskim-tokens/src/counter.rs:101. Do not import skim.
    let count = |text: &str| bpe.encode_with_special_tokens(text).len();
    Ok(TokenCounts {
        stdout: prefix_with(stdout, count),
        stderr_tokens: count(&String::from_utf8_lossy(stderr)),
    })
}

pub(super) fn prefix_with<'a>(stdout: &'a str, mut count: impl FnMut(&'a str) -> usize) -> Cuts {
    let mut cut = Cuts::default();
    let mut total = 0usize;
    for (index, line) in stdout.split_inclusive('\n').enumerate() {
        total = total.saturating_add(count(line));
        if total > 8000 {
            break;
        }
        cut.at_8000 = index + 1;
        if total <= 2000 {
            cut.at_2000 = index + 1;
        }
    }
    cut
}
