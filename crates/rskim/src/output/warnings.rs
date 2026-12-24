//! The line that names warnings a compressed view does not show.
//!
//! Many tools write their warnings to stderr, and most parsers read stdout
//! only. This module counts such warnings, so that no view hides one silently.

use std::sync::LazyLock;

use regex::Regex;

/// The first line of one warning: `warning: …`, `warning[E0133]: …`,
/// `WARN …`, `[warn] …`, `npm warn …`, or a compiler location followed by
/// `: warning: …`.
static RE_WARNING_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^\s*(?:npm )?\[?warn(?:ing)?\b[\]:\[ ]|^\S+: warning\b").expect("valid regex")
});

/// Cargo's own count of the warnings above it. It is not one more warning.
static RE_CARGO_WARNING_COUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^warning: .* generated \d+ warnings?\b").expect("valid regex"));

/// Count the warnings in `raw` whose first line is not in `shown`.
pub(crate) fn hidden_warnings(raw: &str, shown: &str) -> usize {
    raw.lines()
        .filter(|line| RE_WARNING_LINE.is_match(line) && !RE_CARGO_WARNING_COUNT.is_match(line))
        .filter(|line| !shown.contains(line.trim()))
        .count()
}

/// The ADR-011 class-1 line for `count` hidden warnings of `program`.
pub(crate) fn hidden_warnings_marker(program: &str, count: usize, remedy: &str) -> String {
    let unit = if count == 1 { "warning" } else { "warnings" };
    format!("[skim] {program}: {count} {unit} not shown \u{2014} {remedy}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_each_warning_once_and_not_the_cargo_total() {
        let raw = "warning: unused variable: `x`\n --> src/lib.rs:1:2\n\
                   warning: unused variable: `x`\n --> src/a.rs:1:2\n\
                   warning: `demo` (lib test) generated 2 warnings\n    Finished in 0.1s\n";
        assert_eq!(hidden_warnings(raw, "pass: 1"), 2);
    }

    #[test]
    fn counts_the_forms_of_other_tools() {
        for line in [
            "npm warn deprecated glob@7: old",
            "npm WARN deprecated glob@7: old",
            "WARNING: pip is old",
            "[warn] a.js",
            "a.c:1:2: warning: unused",
            "ld: warning: old",
            "warning[E0133]: unsafe",
        ] {
            assert_eq!(hidden_warnings(line, ""), 1, "{line}");
        }
    }

    #[test]
    fn ignores_other_lines_and_warnings_that_the_view_shows() {
        assert_eq!(hidden_warnings("0 warnings\nwarnings: 3\nwarned\n", ""), 0);
        assert_eq!(hidden_warnings("  warning: x\n", "body\nwarning: x\n"), 0);
    }

    #[test]
    fn marker_uses_the_singular_for_one() {
        assert_eq!(
            hidden_warnings_marker("cargo", 1, "SKIM_PASSTHROUGH=1 for full output"),
            "[skim] cargo: 1 warning not shown \u{2014} SKIM_PASSTHROUGH=1 for full output"
        );
    }
}
