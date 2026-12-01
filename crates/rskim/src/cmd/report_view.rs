//! Row caps, counts and notices for bounded command reports.

use std::fmt;

use serde::Serialize;

/// Default row cap for a detail view.
pub(crate) const DETAIL_ROWS: usize = 25;

/// Rows that qualify for a list, and the rows shown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub(crate) struct Count {
    pub(crate) total: usize,
    pub(crate) shown: usize,
}

impl Count {
    /// Rows that the cap hides.
    #[must_use]
    pub(crate) fn hidden(self) -> usize {
        self.total.saturating_sub(self.shown)
    }
}

/// Report hidden rows and the flag that shows them, or return `None` at zero.
/// Pass a remedy made of fixed text and known flag values, not raw input.
#[must_use]
pub(crate) fn more_line(hidden: usize, remedy: impl fmt::Display) -> Option<String> {
    (hidden > 0).then(|| format!("{hidden} more ({remedy})"))
}

/// Keep a report label only if it satisfies the shared safe-name rule.
#[must_use]
pub(crate) fn safe_label(label: &str) -> &str {
    if super::session_sidecar::is_safe_marker_tool(label) {
        label
    } else {
        "(other)"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn safe_label_keeps_safe_names_and_hides_others() {
        for label in ["cargo", "server_2", "clang++", "a.b-c"] {
            assert_eq!(safe_label(label), label);
        }
        for label in ["", "../tool", "command arg", "line\nbreak", "café"] {
            assert_eq!(safe_label(label), "(other)");
        }
    }

    #[test]
    fn more_line_names_the_exact_count_and_remedy() {
        assert_eq!(
            more_line(25, format_args!("--detail {}", "commands")).as_deref(),
            Some("25 more (--detail commands)")
        );
    }

    #[test]
    fn more_line_is_absent_when_no_rows_are_hidden() {
        assert_eq!(more_line(0, "raise the limit"), None);
    }

    #[test]
    fn count_reports_the_difference_as_hidden_rows() {
        assert_eq!(Count { total: 8, shown: 3 }.hidden(), 5);
    }

    #[test]
    fn count_serializes_total_then_shown() {
        let count = Count { total: 8, shown: 3 };
        assert_eq!(
            serde_json::to_string(&count).unwrap(),
            r#"{"total":8,"shown":3}"#
        );
    }

    #[test]
    fn count_does_not_report_hidden_rows_when_shown_exceeds_total() {
        assert_eq!(Count { total: 2, shown: 3 }.hidden(), 0);
    }
}
