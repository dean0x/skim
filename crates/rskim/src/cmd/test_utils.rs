//! Shared test helpers for subcommands.
//!
//! Provides canonical `make_output`, `make_output_full`, `make_output_stderr`,
//! and `load_fixture` helpers so that subcommand parsers (e.g. `log`, `eslint`,
//! `mypy`) construct `CommandOutput` values consistently — `Duration::ZERO`
//! rather than arbitrary durations, and a single fixture-loading path rather
//! than per-module duplicates.  New subcommand parsers should import from here
//! rather than defining local equivalents.

use std::path::Component;
use std::time::Duration;

use crate::runner::CommandOutput;

/// Build a `CommandOutput` from stdout only.
///
/// Sets `stderr` to empty, `exit_code` to `Some(0)`, and
/// `duration` to `Duration::ZERO`. Use this for the common
/// successful-output case.
pub(crate) fn make_output(stdout: &str) -> CommandOutput {
    CommandOutput {
        stdout: stdout.to_string(),
        stderr: String::new(),
        exit_code: Some(0),
        duration: Duration::ZERO,
    }
}

/// Build a `CommandOutput` with explicit stdout, stderr, and exit code.
///
/// Use when the test needs to exercise non-zero exits, stderr content,
/// or absent exit codes (`None`).
pub(crate) fn make_output_full(
    stdout: &str,
    stderr: &str,
    exit_code: Option<i32>,
) -> CommandOutput {
    CommandOutput {
        stdout: stdout.to_string(),
        stderr: stderr.to_string(),
        exit_code,
        duration: Duration::ZERO,
    }
}

/// Build a `CommandOutput` where all output is on stderr and exit code is 0.
///
/// Use for tools that write to stderr by default (e.g. `wget`, `curl`).
/// Equivalent to `make_output_full("", stderr, Some(0))` but clarifies
/// the intent at the call site.
pub(crate) fn make_output_stderr(stderr: &str) -> CommandOutput {
    CommandOutput {
        stdout: String::new(),
        stderr: stderr.to_string(),
        exit_code: Some(0),
        duration: Duration::ZERO,
    }
}

/// Load a test fixture from `tests/fixtures/cmd/{subdir}/{name}`.
///
/// Both `subdir` and `name` must be single path components — no `/`, `\`,
/// or `..` are allowed. This prevents directory traversal from reaching
/// files outside the fixtures tree. Panics with a clear message if the
/// arguments are invalid or if the fixture file cannot be read, so test
/// failures surface the problem immediately.
pub(crate) fn load_fixture(subdir: &str, name: &str) -> String {
    fn is_single_normal(s: &str) -> bool {
        let mut it = std::path::Path::new(s).components();
        matches!(it.next(), Some(Component::Normal(_))) && it.next().is_none()
    }
    assert!(
        is_single_normal(subdir) && is_single_normal(name),
        "load_fixture: subdir/name must be a single path component, got subdir={subdir:?} name={name:?}"
    );
    let mut path = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.push("tests/fixtures/cmd");
    path.push(subdir);
    path.push(name);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("Failed to load fixture '{name}': {e}"))
}

/// Blank comments and literals before a Rust source contract checks tokens.
/// Keep byte offsets so callers can also inspect individual source ranges.
pub(super) fn blank_rust_source(source: &str) -> String {
    let tree = rskim_core::Parser::new(rskim_core::Language::Rust)
        .unwrap()
        .parse(source)
        .unwrap();
    let mut bytes = source.as_bytes().to_vec();
    let root = tree.root_node();
    assert!(
        !root.has_error(),
        "source contract input must parse as Rust"
    );
    let mut cursor = root.walk();
    let mut descend = true;
    for _ in 0..=2 * root.descendant_count() {
        if descend {
            let node = cursor.node();
            let skip = matches!(
                node.kind(),
                "line_comment"
                    | "block_comment"
                    | "string_literal"
                    | "raw_string_literal"
                    | "char_literal"
            );
            if skip {
                bytes[node.byte_range()].fill(b' ');
            } else if cursor.goto_first_child() {
                continue;
            }
        }
        if cursor.goto_next_sibling() {
            descend = true;
        } else if cursor.goto_parent() {
            descend = false;
        } else {
            return String::from_utf8(bytes).unwrap();
        }
    }
    panic!("Rust source cursor did not finish");
}

/// Tokenize blanked source and treat raw identifiers as their ordinary names.
pub(super) fn rust_source_tokens(source: &str) -> Vec<&str> {
    static TOKEN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"(?:r#)?[\p{XID_Start}_][\p{XID_Continue}]*|::|[^\s]").unwrap()
    });
    TOKEN
        .find_iter(source)
        .map(|m| m.as_str().strip_prefix("r#").unwrap_or(m.as_str()))
        .collect()
}

/// Reject the assignment variants even in grouped imports or bare patterns.
pub(super) fn names_assignment_variant(tokens: &[&str]) -> bool {
    tokens
        .iter()
        .any(|token| matches!(*token, "Plain" | "OwnMember"))
}
