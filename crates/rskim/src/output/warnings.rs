//! The line that names warnings a compressed view does not show.
//!
//! Many tools write their warnings to stderr, and most parsers read stdout
//! only. This module counts such warnings, so that no view hides one silently.
//!
//! A parser can also read stderr and show a warning in another form
//! (`rule: path:1`, `warning: text`). Each such view keeps the place or the text
//! of the warning. So a warning counts as hidden only if the view has neither.

use std::collections::HashMap;
use std::sync::LazyLock;

use aho_corasick::AhoCorasick;
use regex::{Captures, Regex};

/// The first line of one warning, with its text and, if it has one, its place
/// (`a.c:1`): `warning: …`, `warning[E0133]: …`, `WARN …`, `[warn] …`,
/// `npm warn …`, a name or a compiler location followed by `: warning: …`, the
/// Node form `(node:4711) [CODE] NameWarning: …`, or a log line of `key=value` fields
/// with `level=warning`. The form `  ! …` is a warning only in the text of biome.
static RE_WARNING_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)^(?:\s*(?:npm )?\[?warn(?:ing)?\b[\]:\[ ](?:\S*\]:)?",
        r"|(?:(?P<place>\S+?:\d+)(?::\d+)?|\S+): warning\b:?",
        r"|\(node:\d+\) (?:\[[^\]]*\] )?\w*warning(?::|$)",
        r"|(?P<biome>  [!⚠] )",
        r#"|\s*(?:\w+=(?:"(?:\\.|[^"\\])*"|[^\s"]*) )*level=warn(?:ing)?(?: msg="?| |$))"#,
        r#"\s*(?P<text>.*?)"?\s*$"#,
    ))
    .expect("valid regex")
});

/// Cargo's own count of the warnings above it. It is not one more warning.
static RE_CARGO_WARNING_COUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^warning: .* generated \d+ warnings?\b").expect("valid regex"));

/// What a view in another form keeps of the warning in `line`: its place and its
/// text. A warning that has neither has only its line.
fn traces<'a>(line: &'a str, warning: &Captures<'a>) -> Vec<&'a str> {
    let traces: Vec<&str> = ["place", "text"]
        .into_iter()
        .filter_map(|name| warning.name(name))
        .map(|trace| trace.as_str())
        .filter(|trace| !trace.is_empty())
        .collect();
    if traces.is_empty() {
        vec![line.trim()]
    } else {
        traces
    }
}

/// Count the warnings in `raw`, the text of `program`, that `shown` does not have, not
/// as a line and not in another form.
///
/// One pass over `shown` finds all the warnings, so the time does not grow with the
/// product of the two sizes.
pub(crate) fn hidden_warnings(program: &str, raw: &str, shown: &str) -> usize {
    let mut hidden: HashMap<&str, (usize, Vec<&str>)> = HashMap::new();
    for line in raw.lines() {
        if let Some(warning) = RE_WARNING_LINE.captures(line)
            && !RE_CARGO_WARNING_COUNT.is_match(line)
            && (program == "biome" || warning.name("biome").is_none())
        {
            let new = || (0, traces(line, &warning));
            hidden.entry(line.trim()).or_insert_with(new).0 += 1;
        }
    }
    for line in shown.lines() {
        hidden.remove(line.trim());
    }
    if !hidden.is_empty() && !shown.is_empty() {
        let (lines, traces): (Vec<&str>, Vec<&str>) = hidden
            .iter()
            .flat_map(|(line, (_, traces))| traces.iter().map(|trace| (*line, *trace)))
            .unzip();
        // Without the search nothing is certain, so no warning counts as hidden.
        let Ok(matcher) = AhoCorasick::new(&traces) else {
            return 0;
        };
        for found in matcher.find_overlapping_iter(shown) {
            hidden.remove(lines[found.pattern().as_usize()]);
        }
    }
    hidden.values().map(|(count, _)| count).sum()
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
        assert_eq!(hidden_warnings("tool", raw, "pass: 1"), 2);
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
            "go: warning: \"./x\" matched no packages",
            "warning[E0133]: unsafe",
            "level=warning msg=\"[runner] level=warning is old\"",
            "time=\"2026-01-02T03:04:05Z\" level=warning msg=\"a \\\"b\\\"\"",
            "time=2026-01-02T03:04:05Z level=WARN msg=old",
            "WARNING:",
            "(node:4711) ESLintIgnoreWarning: The \".eslintignore\" file is no longer supported.",
            "(node:4711) [DEP0040] DeprecationWarning: The `punycode` module is deprecated.",
            "(node:4711) Warning: old",
        ] {
            assert_eq!(hidden_warnings("tool", line, "pass: 1"), 1, "{line}");
        }
    }

    /// biome marks a warning with `!` or `⚠`. For another tool that is a normal line.
    #[test]
    fn the_marks_of_biome_count_only_for_biome() {
        for line in [
            "  ! The property experimentalScannerIgnores is deprecated.",
            "  ⚠ The property experimentalScannerIgnores is deprecated.",
        ] {
            assert_eq!(hidden_warnings("biome", line, "pass: 1"), 1, "{line}");
            for tool in ["cargo", "eslint", "go", "npm", "oxlint", "vitest"] {
                assert_eq!(hidden_warnings(tool, line, "pass: 1"), 0, "{tool}: {line}");
            }
        }
    }

    /// Recorded text of the tools other than biome, each with the start of its lines
    /// that are a warning. No other line counts.
    #[test]
    fn no_other_line_of_a_recorded_output_counts() {
        const NONE: &[&str] = &[];
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
        for (tool, file, warnings) in [
            ("cargo", "plain_parity/cargo_error.json.stderr", NONE),
            ("cargo", "plain_parity/cargo_error.stderr", NONE),
            (
                "cargo",
                "plain_parity/cargo_warnings.stderr",
                &["warning: unused variable", "warning: function `helper`"],
            ),
            ("cargo", "cmd/test/cargo_nextest_fail.txt", NONE),
            ("cargo", "cmd/test/cargo_regex_fail.txt", NONE),
            ("docker", "cmd/infra/docker_build_buildkit.txt", NONE),
            ("docker", "cmd/infra/docker_build_legacy.txt", NONE),
            ("dotnet", "cmd/test/dotnet_fail.txt", NONE),
            ("eslint", "cmd/lint/eslint_text.txt", NONE),
            ("go", "cmd/test/go_test_text.txt", NONE),
            ("go", "plain_parity/go_mixed_failure.stderr", NONE),
            ("go", "plain_parity/go_mixed_failure.stdout", NONE),
            ("golangci-lint", "cmd/lint/golangci_text.txt", NONE),
            (
                "make",
                "cmd/build/make_warnings_only.txt",
                &["main.c:12:5: warning:", "main.c:30:10: warning:"],
            ),
            ("mypy", "cmd/lint/mypy_text.txt", NONE),
            ("npm", "cmd/pkg/npm_install_text.txt", NONE),
            // oxlint gives its findings in the form of biome. They are on stdout, and
            // its parser reads them there.
            ("oxlint", "cmd/lint/oxlint_text.txt", NONE),
            ("oxlint", "plain_parity/oxlint_1_94_fail.stdout", NONE),
            ("pip", "cmd/pkg/pip_install.txt", NONE),
            ("pnpm", "cmd/pkg/pnpm_install.txt", NONE),
            (
                "prettier",
                "cmd/lint/prettier_check_fail_spaces.txt",
                &["[warn] src/My C", "[warn] src/My O", "[warn] Code style"],
            ),
            ("pytest", "cmd/test/pytest_mixed.txt", NONE),
            ("rubocop", "cmd/lint/rubocop_text.txt", NONE),
            ("ruff", "cmd/lint/ruff_text.txt", NONE),
            ("rustfmt", "cmd/lint/rustfmt_check_fail.txt", NONE),
            ("swift", "cmd/test/swift_fail.txt", NONE),
            (
                "swiftlint",
                "cmd/lint/swiftlint_text.txt",
                &["/path/to/Sources/MyApp/ContentView.swift:15:1: warning:"],
            ),
            ("tsc", "cmd/build/tsc_errors.txt", NONE),
            ("vitest", "cmd/test/vitest_run/before_all.err", NONE),
            ("vitest", "cmd/test/vitest_run/coverage_limit.err", NONE),
            ("vitest", "cmd/test/vitest_run/load.err", NONE),
            ("vitest", "cmd/test/vitest_run/pass.out", NONE),
            ("yarn", "cmd/pkg/yarn_install.txt", NONE),
        ] {
            let text = std::fs::read_to_string(folder.join(file)).expect(file);
            assert!(!text.is_empty(), "{file}");
            let counted: Vec<&str> = text
                .lines()
                .filter(|line| hidden_warnings(tool, line, "") > 0)
                .collect();
            assert_eq!(counted.len(), warnings.len(), "{file}: {counted:?}");
            for (line, warning) in counted.iter().zip(warnings) {
                assert!(line.starts_with(warning), "{file}: {line}");
            }
        }
    }

    #[test]
    fn ignores_other_lines_and_warnings_that_the_view_shows() {
        for line in [
            "0 warnings",
            "warnings: 3",
            "warned",
            "set level=warning for more",
            "level=info msg=\"use level=warning for more\"",
            "level=warnings msg=old",
            "(node:4711) Error: x",
            "(node:4711) Error: ESLintIgnoreWarning: x",
            "(node:4711) the old Warning: x",
            "(Use `node --trace-warnings ...` to show where the warning was created)",
            "a.js (node:4711) Warning: x",
            "  i The configuration schema version does not match the CLI version 2.6.9",
            "  × Found an unknown key `nope`.",
            "    ! x",
        ] {
            for tool in ["biome", "tool"] {
                assert_eq!(hidden_warnings(tool, line, ""), 0, "{tool}: {line}");
            }
        }
        assert_eq!(
            hidden_warnings("tool", "  warning: x\n", "body\nwarning: x\n"),
            0
        );
    }

    #[test]
    fn a_warning_in_another_form_is_not_hidden() {
        for (raw, shown) in [
            // By its place: the view names the rule and not the text.
            (
                "a.swift:1:2: warning: Long line (line_length)",
                " line_length (1 warning):\n  a.swift:1\n",
            ),
            ("a.py:7: warning: old", " (unknown) (1 warning):\n  a.py:7"),
            (
                "a.c:1:2: warning: first\na.c:1:9: warning: second",
                "  a.c:1",
            ),
            // By its text.
            ("[warn] src/a.js", " formatting (1 warning):\n  src/a.js:0"),
            ("WARNING: pip runs as root", " warning: pip runs as root"),
            ("warning[E0133]: unsafe call", " E0133: unsafe call"),
            ("level=warning msg=\"x is old\"", "x is old"),
            (
                "(node:4711) [DEP0040] DeprecationWarning: x is old",
                "x is old",
            ),
        ] {
            assert_eq!(hidden_warnings("tool", raw, shown), 0, "{raw}");
            let other = format!("warning: no config\n{raw}\nwarning: no config\n");
            assert_eq!(hidden_warnings("tool", &other, shown), 2, "{raw}");
        }
    }

    #[test]
    fn a_warning_inside_a_longer_shown_line_is_not_hidden() {
        let raw = "warning: x\nwarning: x and y\nwarning: z\nwarning: z\n";
        let shown = "1. warning: x and y (2 times)\n";
        assert_eq!(hidden_warnings("tool", raw, shown), 2);
    }

    #[test]
    fn many_warnings_in_a_long_view_need_no_quadratic_search() {
        let raw: String = (0..40_000)
            .map(|i| format!("warning: unused variable `value_{i:05}` in a long line\n"))
            .collect();
        let shown = raw.replace("`value_", "`name_");
        let start = std::time::Instant::now();
        assert_eq!(hidden_warnings("tool", &raw, &shown), 40_000);
        assert_eq!(hidden_warnings("tool", &raw, &raw), 0);
        // A search of the whole view for each line takes minutes in a test build.
        assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
    }

    #[test]
    fn marker_uses_the_singular_for_one() {
        assert_eq!(
            hidden_warnings_marker("cargo", 1, "SKIM_PASSTHROUGH=1 for full output"),
            "[skim] cargo: 1 warning not shown \u{2014} SKIM_PASSTHROUGH=1 for full output"
        );
    }
}
