//! How much text the agent gets, with and without skim.
//!
//! Claude Code gives the whole output of a shell command only up to a limit.
//! Above it, the agent gets the path of a saved file and a short preview. So
//! the full text is not what a long output costs.

use super::Caller;

/// Claude Code docs, Bash tool: an output above about 30,000 characters is
/// saved to a file.
pub(crate) const OUTPUT_LIMIT_CHARS: u64 = 30_000;

/// Same source: the preview of a saved output has up to 2,000 characters.
pub(crate) const PREVIEW_CHARS: u64 = 2_000;

/// One of the two texts of a row.
#[derive(Clone, Copy, Debug)]
pub(super) struct TextSize {
    pub(super) tokens: u64,
    /// `None` if the row has no character count for this text.
    pub(super) chars: Option<u64>,
}

/// The two texts of one stored row.
#[derive(Clone, Copy, Debug)]
pub(super) struct RowText {
    /// The text that the agent asked for: the window if the row has one.
    pub(super) raw: TextSize,
    pub(super) view: TextSize,
}

/// Tokens of the text that the agent gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct AgentText {
    pub(super) without_skim: u64,
    pub(super) with_skim: u64,
}

/// The text that the agent gets for one run. Give it all rows of that run.
///
/// The rows are the parts of one output, so they share one limit and one
/// preview. This function is the only place that groups them.
///
/// A caller other than Claude Code has no known limit: both numbers are the
/// full tokens. A run of Claude Code with a missing character count gives
/// `None`: nothing tells if its text was above the limit.
pub(super) fn agent_text(caller: Option<&str>, rows: &[RowText]) -> Option<AgentText> {
    let raw = TextSize::total(rows.iter().map(|row| row.raw));
    let view = TextSize::total(rows.iter().map(|row| row.view));
    if caller != Some(Caller::ClaudeCode.as_str()) {
        return Some(AgentText {
            without_skim: raw.tokens,
            with_skim: view.tokens,
        });
    }
    Some(AgentText {
        without_skim: raw.tokens_after_limit()?,
        with_skim: view.tokens_after_limit()?,
    })
}

impl TextSize {
    fn total(parts: impl Iterator<Item = Self>) -> Self {
        let empty = Self {
            tokens: 0,
            chars: Some(0),
        };
        parts.fold(empty, |sum, part| Self {
            tokens: sum.tokens.saturating_add(part.tokens),
            chars: sum
                .chars
                .zip(part.chars)
                .map(|(sum, part)| sum.saturating_add(part)),
        })
    }

    /// The preview has no stored tokens. Estimate them from the average of the text.
    fn tokens_after_limit(self) -> Option<u64> {
        let chars = self.chars?;
        if chars <= OUTPUT_LIMIT_CHARS {
            return Some(self.tokens);
        }
        let preview = u128::from(self.tokens) * u128::from(PREVIEW_CHARS) / u128::from(chars);
        Some(u64::try_from(preview).unwrap_or(self.tokens))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE_CODE: Option<&str> = Some(Caller::ClaudeCode.as_str());

    fn size(tokens: u64, chars: u64) -> TextSize {
        TextSize {
            tokens,
            chars: Some(chars),
        }
    }

    fn row(raw: TextSize, view: TextSize) -> RowText {
        RowText { raw, view }
    }

    fn tokens(without_skim: u64, with_skim: u64) -> Option<AgentText> {
        Some(AgentText {
            without_skim,
            with_skim,
        })
    }

    #[test]
    fn a_raw_text_above_the_limit_costs_its_preview() {
        let view = size(1_000, 4_000);
        for (chars, expected) in [(30_000, 9_000), (30_001, 599)] {
            assert_eq!(
                agent_text(CLAUDE_CODE, &[row(size(9_000, chars), view)]),
                tokens(expected, 1_000),
                "{chars} characters"
            );
        }
    }

    #[test]
    fn a_view_above_the_limit_costs_its_preview() {
        let raw = size(30_000, 120_000);
        for (chars, expected) in [(30_000, 9_000), (30_001, 599)] {
            assert_eq!(
                agent_text(CLAUDE_CODE, &[row(raw, size(9_000, chars))]),
                tokens(500, expected),
                "{chars} characters"
            );
        }
    }

    #[test]
    fn small_rows_of_one_run_share_one_limit_and_one_preview() {
        let file = row(size(300, 1_000), size(100, 400));

        assert_eq!(
            agent_text(CLAUDE_CODE, &[file; 30]),
            tokens(9_000, 3_000),
            "30,000 raw characters together"
        );
        assert_eq!(
            agent_text(CLAUDE_CODE, &[file; 40]),
            tokens(600, 4_000),
            "40,000 raw characters together"
        );
        assert_eq!(
            agent_text(CLAUDE_CODE, &[file; 80]),
            tokens(600, 500),
            "both texts above the limit"
        );
    }

    #[test]
    fn another_caller_gets_the_full_text_at_each_size() {
        for caller in [None, Some("other")] {
            for chars in [10, 30_000, 30_001, 5_000_000] {
                let text = size(9_000, chars);
                assert_eq!(
                    agent_text(caller, &[row(text, text)]),
                    tokens(9_000, 9_000),
                    "{caller:?}, {chars} characters"
                );
            }
        }
    }

    #[test]
    fn a_row_without_character_counts_leaves_a_claude_code_run_unknown() {
        let known = row(size(300, 1_000), size(100, 400));
        let unknown = TextSize {
            tokens: 300,
            chars: None,
        };

        for part in [
            row(unknown, known.view),
            row(known.raw, unknown),
            row(unknown, unknown),
        ] {
            assert_eq!(agent_text(CLAUDE_CODE, &[known, part]), None, "{part:?}");
            assert_eq!(
                agent_text(None, &[part]),
                tokens(part.raw.tokens, part.view.tokens),
                "no limit, so no count is necessary"
            );
        }
    }

    #[test]
    fn a_run_with_no_rows_has_no_text() {
        assert_eq!(agent_text(CLAUDE_CODE, &[]), tokens(0, 0));
    }

    #[test]
    fn stored_numbers_at_the_top_of_the_range_do_not_overflow() {
        let huge = size(u64::MAX, u64::MAX);
        assert_eq!(
            agent_text(CLAUDE_CODE, &[row(huge, huge); 2]),
            tokens(PREVIEW_CHARS, PREVIEW_CHARS)
        );
        assert_eq!(
            agent_text(None, &[row(huge, huge); 2]),
            tokens(u64::MAX, u64::MAX)
        );
    }
}
