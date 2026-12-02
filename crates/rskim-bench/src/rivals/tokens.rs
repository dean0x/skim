//! Offline token measurements on capped child output.

use std::sync::OnceLock;

use anyhow::{Context, Result};
use tiktoken_rs::CoreBPE;

pub const ENCODING: &str = "cl100k_base";
pub const CRATE_VERSION: &str = "0.7.0";

/// Complete stdout lines retained in the adapter's order at each budget.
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

#[derive(Debug, PartialEq, Eq)]
pub enum BudgetInput<'a> {
    Physical(&'a [u8]),
    /// Whole records in adapter order, including their original line endings.
    Ordered(Vec<&'a str>),
    /// Decoded result text, without its transport frames.
    Owned(String),
}

/// Count stdout in the adapter's order. Count stderr separately for INFO only.
#[must_use = "counter initialization can fail"]
pub fn measure(input: BudgetInput<'_>, stderr: &[u8]) -> Result<TokenCounts> {
    let bpe = BPE
        .get_or_init(tiktoken_rs::cl100k_base)
        .as_ref()
        .map_err(|e| anyhow::anyhow!("initializing {ENCODING}: {e}"))?;
    // Copy the rule in crates/rskim-tokens/src/counter.rs:101. Do not import skim.
    let count = |text: &str| bpe.encode_with_special_tokens(text).len();
    Ok(TokenCounts {
        stdout: match input {
            BudgetInput::Physical(bytes) => prefix_with(
                std::str::from_utf8(bytes).context("token counter needs UTF-8 stdout")?,
                count,
            ),
            BudgetInput::Ordered(records) => prefix_lines(records, count),
            BudgetInput::Owned(text) => prefix_with(&text, count),
        },
        stderr_tokens: count(&String::from_utf8_lossy(stderr)),
    })
}

pub(super) fn prefix_with<'a>(stdout: &'a str, count: impl FnMut(&'a str) -> usize) -> Cuts {
    prefix_lines(stdout.split_inclusive('\n'), count)
}

fn prefix_lines<'a>(
    lines: impl IntoIterator<Item = &'a str>,
    mut count: impl FnMut(&'a str) -> usize,
) -> Cuts {
    let mut cut = Cuts::default();
    let mut total = 0usize;
    for (index, line) in lines.into_iter().enumerate() {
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
