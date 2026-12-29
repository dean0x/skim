//! `ls` pass-through and `tree` compression handler (#116, #317).
//!
//! Handles both `skim ls` and `skim tree`, dispatched from `mod.rs`
//! via the `tool_name` parameter.
//!
//! ## ls — native passthrough (ADR-009)
//!
//! `ls` and `ls -la` output is byte-identical to native for typical directory
//! sizes (n=1..80 entries) — the net-savings guard rejects the parsed view, so
//! the structured parser produced zero benefit in the common case.  At larger
//! counts (≥202 entries) the prior structured parser silently dropped entries
//! AND discarded the native `total N` block-count header, causing `| tail -1`
//! and `| wc -l` to diverge from native output — a violation of the
//! lossless-degrade contract.  We therefore emit native output byte-faithfully
//! (ADR-009), exactly as grep and rg do.
//!
//! ## tree — depth and count limit
//!
//! The view leaves out names: those deeper than [`MAX_TREE_DEPTH`] and those
//! past [`MAX_DISPLAY_ENTRIES`]. A marker gives their exact count. Each other
//! line stays as `tree` printed it. With no name to leave out, and for `-J`,
//! `-X` or `-H`, the reader gets the text of `tree`. skim adds no argument.

use std::sync::LazyLock;

use regex::Regex;

use crate::output::canonical::FileResult;
use crate::output::{ParseResult, elision_marker};
use crate::runner::CommandOutput;

use super::{MAX_DISPLAY_ENTRIES, MAX_INPUT_LINES};
use super::{Omission, StdinRead, ToolRoute, run_tool_inner};
use crate::analytics::CommandType;
use crate::cmd::ToolRunConfig;

/// The deepest level of `tree` that the view shows. Level 0 is below a root.
const MAX_TREE_DEPTH: usize = 3;

const CONFIG_TREE: ToolRunConfig<'static> = ToolRunConfig {
    program: "tree",
    env_overrides: &[],
    install_hint: "Install tree via your package manager (e.g., brew install tree)",
    family: "file",
    // skip_ansi_strip: false — RE_TREE_ENTRY matches the drawing at the start of
    // a line, so color codes must go first. The `ls` arm in `run()` has no
    // parser and keeps the strip off for its own reason.
    skip_ansi_strip: false,
    command_type: CommandType::FileOps,
    expected_exit_codes: &[],
    forward_stderr: true,
    skip_net_savings_guard: false,
    synthesize_success_line: None,
    raw_override: None,
    never_passthrough: false,
};

/// Matches a tree line with a name below a root. Each group before the branch
/// is one level. Unicode: `│   ├── `; ASCII: `|   |-- ` and `` `-- ``.
static RE_TREE_ENTRY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^((?:[│|][ \x{a0}]{3}| {4})*)(?:├── |└── |\|-- |`-- |\+-- |\\-- )")
        .expect("valid tree regex")
});

/// Run `skim ls [args...]` or `skim tree [args...]`.
///
/// `tool_name` is either "ls" or "tree", passed by the dispatcher.
pub(crate) fn run(
    args: &[String],
    ctx: &crate::cmd::RunContext,
    tool_name: &str,
) -> anyhow::Result<std::process::ExitCode> {
    match tool_name {
        "tree" => run_tool_inner(
            CONFIG_TREE,
            args,
            ctx,
            |_| {},
            |output, source| {
                (
                    (parse_tree(output), Omission::Unproven),
                    source.failed(|| false),
                )
            },
            ToolRoute::Query(StdinRead::IfReady.for_args(args).into()),
        ),
        _ => super::run_passthrough_tool(
            super::PassthroughSpec {
                stdin: StdinRead::IfReady,
                program: "ls",
                install_hint: "ls is typically pre-installed on Unix systems",
                // ls exits 0 on success and non-zero on errors (no benign non-zero codes).
                expected_exit_codes: &[],
            },
            args,
            ctx,
            parse_ls_impl,
        ),
    }
}

// ============================================================================
// ls: parse (native passthrough)
// ============================================================================

/// Parse function: always native passthrough.
///
/// `ls` output is byte-faithful at native — the structured parser produced no
/// net savings for typical directory sizes and silently dropped entries at
/// large counts (≥202 entries), discarding the native `total N` block-count
/// header and causing `| tail -1` / `| wc -l` to diverge from native output.
/// We therefore emit native output byte-faithfully (ADR-009), exactly as grep
/// and rg do.
///
/// Delegates to [`super::passthrough_parse`] so the byte-faithful contract
/// (ADR-009) has a single implementation across all pure-passthrough handlers.
fn parse_ls_impl(output: &CommandOutput) -> ParseResult<FileResult> {
    super::passthrough_parse(output)
}

// ============================================================================
// tree: parse
// ============================================================================

fn parse_tree(output: &CommandOutput) -> ParseResult<FileResult> {
    match tree_view(&output.stdout) {
        Some(result) => ParseResult::Full(result),
        None => ParseResult::Passthrough(output.stdout.clone()),
    }
}

/// The view of a `tree` listing, or `None` if it leaves out no name.
///
/// A line that is no plain name stays: a root, the report line, and a name with
/// a note such as `[error opening dir]`.
fn tree_view(stdout: &str) -> Option<FileResult> {
    let mut lines: Vec<String> = Vec::new();
    let mut shown = 0usize;
    let mut total = 0usize;

    for (at, line) in stdout.lines().enumerate() {
        // Never a cut: a longer listing is served as it is.
        if at == MAX_INPUT_LINES {
            return None;
        }
        let Some(depth) = tree_depth(line) else {
            lines.push(line.to_string());
            continue;
        };
        total += 1;
        let has_note = line.ends_with(']');
        if has_note || (depth <= MAX_TREE_DEPTH && shown < MAX_DISPLAY_ENTRIES) {
            shown += 1;
            lines.push(line.to_string());
        }
    }

    // The marker comes first: a harness can hide the end of a large output.
    lines.insert(0, elision_marker(shown, total, "entries")?);
    Some(FileResult::new(
        "tree".to_string(),
        total,
        shown,
        lines,
        None,
    ))
}

/// The level of a line with a name below a root, or `None` for another line.
fn tree_depth(line: &str) -> Option<usize> {
    let levels = RE_TREE_ENTRY.captures(line)?.get(1)?.as_str();
    Some(levels.chars().count() / 4)
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::test_utils::{load_fixture, make_output};

    // ========================================================================
    // Config asymmetry: ls passthrough arm vs CONFIG_TREE
    // ========================================================================

    /// CONFIG_TREE.skip_ansi_strip must stay false.
    ///
    /// tree genuinely parses its output via RE_TREE_ENTRY, which matches
    /// box-drawing characters at line-start.  An ANSI prefix ahead of the
    /// box-drawing character would prevent the regex from matching and silently
    /// drop the line.  The strip (skip_ansi_strip: false) neutralises ANSI
    /// before the regex runs, preserving parse correctness.
    ///
    /// The ls passthrough arm by contrast returns RawPassthrough (no parser), so its
    /// bytes reach the reader after the strip step — the opposite situation.
    ///
    /// This test pins the asymmetry explicitly so it does not read as an
    /// oversight and is not accidentally homogenised with the ls passthrough arm.
    /// The assertion is intentionally on a constant: the test suite will fail
    /// if someone changes CONFIG_TREE.skip_ansi_strip to true without
    /// verifying that try_parse_tree_text handles ANSI-prefixed box-drawing lines.
    #[test]
    #[allow(clippy::assertions_on_constants)]
    fn test_config_tree_skip_ansi_strip_is_false() {
        assert!(
            !CONFIG_TREE.skip_ansi_strip,
            "CONFIG_TREE.skip_ansi_strip must stay false: tree genuinely parses \
             its output via RE_TREE_ENTRY and requires ANSI stripping before the \
             regex runs; see the CONFIG_TREE comment for the full rationale. \
             If tree is ever made passthrough, flip this to true at that time."
        );
    }

    // ========================================================================
    // parse_ls_impl: always passthrough
    // ========================================================================

    #[test]
    fn test_parse_ls_impl_is_passthrough() {
        // parse_ls_impl must always return RawPassthrough so that execution.rs
        // serves output.stdout byte-faithfully (native ls format).
        // ls output is byte-identical to native at typical sizes; at large counts
        // the prior structured parser silently dropped entries and discarded the
        // `total N` block-count header (ADR-009).
        let input = "file1.txt\nfile2.txt\nsubdir\n";
        let output = make_output(input);
        let result = parse_ls_impl(&output);
        assert!(
            matches!(result, ParseResult::RawPassthrough),
            "parse_ls_impl must return RawPassthrough (byte-faithful stdout pass-through): got {}",
            result.tier_name()
        );
    }

    #[test]
    fn test_parse_ls_impl_empty_is_passthrough() {
        let output = make_output("");
        let result = parse_ls_impl(&output);
        assert!(
            matches!(result, ParseResult::RawPassthrough),
            "Empty ls output must return RawPassthrough, got {}",
            result.tier_name()
        );
    }

    // ========================================================================
    // tree tests
    // ========================================================================

    #[test]
    fn a_listing_with_nothing_to_leave_out_is_passthrough() {
        for input in ["", &load_fixture("file", "tree_basic.txt")] {
            assert!(parse_tree(&make_output(input)).is_passthrough());
        }
    }

    #[test]
    fn each_drawing_gives_the_level_of_a_name() {
        assert_eq!(tree_depth("|-- src"), Some(0));
        assert_eq!(tree_depth("`-- src"), Some(0));
        assert_eq!(tree_depth("|   |-- lib.rs"), Some(1));
        assert_eq!(tree_depth("│\u{a0}\u{a0}     └── lib.rs"), Some(2));
        for other in [".", "src", "", "3 directories, 2 files"] {
            assert_eq!(tree_depth(other), None, "{other:?}");
        }
    }

    #[test]
    fn the_marker_counts_each_name_that_the_view_leaves_out() {
        let mut input = String::from(".\n");
        for i in 0..MAX_DISPLAY_ENTRIES + 5 {
            input.push_str(&format!("|-- f{i}\n"));
        }
        input.push_str("|   |   |   |   |-- deep\n|   |   |   |   |-- d [error opening dir]\n");
        let view = tree_view(&input).expect("names are left out");

        let (shown, total) = (MAX_DISPLAY_ENTRIES + 1, MAX_DISPLAY_ENTRIES + 7);
        assert_eq!((view.shown_count, view.total_count), (shown, total));
        assert_eq!(
            view.entries[0],
            elision_marker(shown, total, "entries").expect("marker")
        );
        assert!(
            view.entries
                .iter()
                .any(|l| l.ends_with("[error opening dir]"))
        );
    }
}
