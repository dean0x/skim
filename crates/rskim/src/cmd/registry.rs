//! Subcommand registry for skim CLI.
//!
//! Provides the authoritative lists of known subcommands, meta/management
//! subcommands, and wrapper targets, along with the lookup functions used by
//! the dispatch router, shell completion, and wrapper installer.

use std::sync::LazyLock;

/// Known subcommands that the pre-parse router will recognize.
///
/// IMPORTANT: Only register subcommands we will actually implement.
/// Keep this list exact — no broad patterns. See GRANITE lesson #336.
///
/// v2.8.0: Flat dispatch — tool names are top-level subcommands.
///
/// NOTE: This array is NOT used by the dispatch router. Its current purposes are:
///   1. Shell completion candidates (completions subcommand)
///   2. Sync-guard test (`test_dispatch_covers_all_known_subcommands`) — asserts
///      every registered name reaches a match arm in `dispatch()` without panicking.
///
/// INVARIANT: must remain in ascending lexicographic order so that
/// `is_known_subcommand` can use `binary_search` — O(log n) instead of O(n).
/// The `test_known_subcommands_are_sorted` test enforces this.
pub(crate) const KNOWN_SUBCOMMANDS: &[&str] = &[
    "agents",        // meta: skim management
    "aws",           // infrastructure
    "biome",         // linter
    "black",         // linter
    "cargo",         // multi-category dispatcher
    "completions",   // meta: skim management
    "curl",          // infrastructure
    "cypress",       // test runner
    "df",            // file operations
    "diff",          // file operations
    "dig",           // infrastructure
    "discover",      // meta: skim management
    "docker",        // infrastructure
    "doctor",        // meta: skim management
    "dotnet",        // test runner / passthrough
    "dprint",        // linter
    "du",            // file operations
    "env",           // file operations
    "eslint",        // linter
    "find",          // file operations
    "gh",            // infrastructure
    "git",           // multi-category dispatcher
    "go",            // multi-category dispatcher
    "gofmt",         // linter
    "golangci-lint", // linter (binary name is `golangci-lint`, not `golangci`)
    "gradle",        // build tool
    "gradlew",       // build tool
    "graph",         // meta: skim call graph
    "grep",          // file operations
    "heatmap",       // meta: skim management
    "init",          // meta: skim management
    "jest",          // test runner
    "kubectl",       // infrastructure
    "learn",         // meta: skim management
    "log",           // meta: skim management (log compression, not a system tool)
    "ls",            // file operations
    "make",          // build tool
    "mvn",           // build tool
    "mvnw",          // build tool
    "mypy",          // linter
    "mysql",         // database
    "npm",           // package manager
    "nslookup",      // infrastructure
    "oxlint",        // linter
    "pip",           // package manager
    "playwright",    // test runner
    "pnpm",          // package manager
    "prettier",      // linter
    "printenv",      // file operations
    #[cfg(feature = "proxy")]
    "proxy", // meta: skim Layer-3 HTTP reverse proxy (#303)
    "ps",            // file operations
    "psql",          // database
    "pytest",        // test runner
    "rewrite",       // meta: skim management
    "rg",            // file operations
    "rubocop",       // linter
    "ruff",          // linter
    "rustfmt",       // linter
    "search",        // meta: skim management
    "sqlite3",       // database
    "stats",         // meta: skim management
    "swift",         // test runner / passthrough
    "swiftlint",     // linter
    "terraform",     // infrastructure
    "tree",          // file operations
    "tsc",           // build tool
    "vitest",        // test runner
    "wc",            // file operations
    "wget",          // infrastructure
    "yarn",          // package manager
];

/// Meta/management subcommands that belong to skim itself.
///
/// These should NOT be wrapper targets in `~/.skim/bin/` because:
/// 1. They manage skim, not external tools — wrapping them would create confusing
///    recursive behaviour (e.g. `~/.skim/bin/init` would invoke `skim init`).
/// 2. A sub-agent invoking `init` is almost certainly invoking skim's own init,
///    not a tool named "init" — the wrapper would intercept incorrectly.
///
/// Everything in KNOWN_SUBCOMMANDS that is NOT in META_SUBCOMMANDS is a valid
/// wrapper target (i.e. it wraps an external tool of the same name).
///
/// SYNC NOTE: if you add a new meta subcommand to KNOWN_SUBCOMMANDS, add it
/// here too. The `test_meta_subcommands_are_in_known_subcommands` sync-guard
/// test will catch any entries that are in META but not in KNOWN.
///
/// ### Classification notes
///
/// - **`log`**: skim's own log-compression subcommand (pipes stdin through a
///   structured-log filter). There is no standard system tool called `log` that
///   agents invoke, so creating a `~/.skim/bin/log` symlink would be wrong.
///   META classification is intentional — it prevents the symlink from being
///   created by `skim init --wrappers`.
pub(crate) const META_SUBCOMMANDS: &[&str] = &[
    "agents",
    "completions",
    "discover",
    "doctor",
    "graph",
    "heatmap",
    "init",
    "learn",
    "log",
    #[cfg(feature = "proxy")]
    "proxy", // meta: skim Layer-3 HTTP reverse proxy (server, not a tool to intercept)
    "rewrite",
    "search",
    "stats",
];

/// Check whether `name` is a registered meta/management subcommand.
///
/// Meta subcommands are skim's own management commands and are NOT valid
/// wrapper targets (see [`META_SUBCOMMANDS`]).
///
/// Uses binary search because `META_SUBCOMMANDS` is sorted — O(log n) vs O(n)
/// for `.contains()`. At 10 entries the difference is negligible per call, but
/// this runs on every invocation via `detect_argv0_for()` so correctness of the
/// invariant matters more than the raw savings.
///
/// INVARIANT: `META_SUBCOMMANDS` must remain sorted. The
/// `test_meta_subcommands_are_sorted` test enforces this.
pub(crate) fn is_meta_subcommand(name: &str) -> bool {
    META_SUBCOMMANDS.binary_search(&name).is_ok()
}

/// Precomputed list of wrapper targets — computed once at first use via [`LazyLock`].
///
/// Filtering `KNOWN_SUBCOMMANDS` against `META_SUBCOMMANDS` on every
/// `wrapper_targets()` call allocates a new `Vec`. Since the result is
/// deterministic (both arrays are `'static` and never mutated), we pay the
/// allocation cost once and return a reference to it on every subsequent call.
static WRAPPER_TARGETS: LazyLock<Vec<&'static str>> = LazyLock::new(|| {
    KNOWN_SUBCOMMANDS
        .iter()
        .filter(|&&name| !is_meta_subcommand(name))
        .copied()
        .collect()
});

/// Return the list of subcommand names that are valid wrapper targets.
///
/// These are all [`KNOWN_SUBCOMMANDS`] that are NOT in [`META_SUBCOMMANDS`].
/// Each name corresponds to an external tool that skim can compress output for.
///
/// Used by the wrapper installer to determine which symlinks to create in
/// `~/.skim/bin/`.
///
/// Returns a reference to a precomputed static list — no allocation on repeated
/// calls (see [`WRAPPER_TARGETS`]).
///
/// LIMITATION: `install_wrappers_in` only iterates this list to create or
/// update symlinks — it never removes names that have left the set. A
/// pre-existing `~/.skim/bin/<tool>` symlink from an older install becomes
/// an orphan when a tool is renamed or removed from `KNOWN_SUBCOMMANDS`
/// (e.g. a `~/.skim/bin/golangci` link persists after the rename to
/// `golangci-lint`). Pruning orphaned symlinks would require diffing the
/// on-disk set against this list; that is a future follow-up.
pub(crate) fn wrapper_targets() -> &'static [&'static str] {
    &WRAPPER_TARGETS
}

/// Check whether `name` is a registered subcommand.
///
/// Uses binary search because [`KNOWN_SUBCOMMANDS`] is sorted — O(log n) vs O(n)
/// for `.contains()`. Consistent with [`is_meta_subcommand`] which applies the
/// same pattern to [`META_SUBCOMMANDS`].
///
/// INVARIANT: `KNOWN_SUBCOMMANDS` must remain sorted. The
/// `test_known_subcommands_are_sorted` test enforces this.
pub(crate) fn is_known_subcommand(name: &str) -> bool {
    KNOWN_SUBCOMMANDS.binary_search(&name).is_ok()
}

/// Read-only tool wrappers: subcommands that only inspect the filesystem or
/// process state and never modify it.
///
/// Used at install time to annotate wrappers with their permission tier.
/// INVARIANT: this registry is install-time-only — it must NOT be referenced
/// from any rewrite/dispatch code path. (Enforced by
/// `contract_read_only_subcommands_absent_from_rewrite_dispatch`.) A deliberate
/// future addition must be accompanied by a test edit
/// so drift is never silent.
///
/// INVARIANT: must remain in ascending lexicographic order so that
/// `is_read_only` can use `binary_search`.
/// The `test_read_only_subcommands_are_sorted` test enforces this.
///
/// INVARIANT: every entry must also be in `KNOWN_SUBCOMMANDS` and in
/// `wrapper_targets()`. Tests enforce both.
///
/// INVARIANT: every option of an entry must be read-only, because a seeded
/// prefix entry does not bound the arguments. No option may write a file or
/// start a program that the caller names. `find`, `rg` and `tree` fail this
/// rule, so they are not here. (`diff -l` starts `pr`, a fixed program with
/// fixed arguments; that is accepted.)
/// `test_read_only_subcommands_exclude_tools_with_non_read_only_options`
/// enforces this for the known cases.
pub(crate) static READ_ONLY_SUBCOMMANDS: &[&str] = &["df", "diff", "du", "grep", "ls", "wc"];

/// Check whether `tool` is a read-only subcommand.
///
/// Uses binary search because [`READ_ONLY_SUBCOMMANDS`] is sorted — O(log n).
pub(crate) fn is_read_only(tool: &str) -> bool {
    READ_ONLY_SUBCOMMANDS.binary_search(&tool).is_ok()
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // ========================================================================
    // META_SUBCOMMANDS sync-guard tests
    // ========================================================================

    /// Every entry in META_SUBCOMMANDS must also exist in KNOWN_SUBCOMMANDS.
    #[test]
    fn test_meta_subcommands_are_in_known_subcommands() {
        for &meta in META_SUBCOMMANDS {
            assert!(
                is_known_subcommand(meta),
                "META_SUBCOMMANDS entry '{meta}' is not in KNOWN_SUBCOMMANDS — \
                 every meta subcommand must also be registered in KNOWN_SUBCOMMANDS"
            );
        }
    }

    /// wrapper_targets() must not contain any meta subcommands.
    #[test]
    fn test_wrapper_targets_contains_no_meta_subcommands() {
        let targets = wrapper_targets();
        for &meta in META_SUBCOMMANDS {
            assert!(
                !targets.contains(&meta),
                "wrapper_targets() returned meta subcommand '{meta}' — \
                 meta subcommands must not be wrapper targets"
            );
        }
    }

    /// wrapper_targets() length must equal KNOWN minus META.
    #[test]
    fn test_wrapper_targets_count_equals_known_minus_meta() {
        let targets = wrapper_targets();
        let expected_len = KNOWN_SUBCOMMANDS.len() - META_SUBCOMMANDS.len();
        assert_eq!(
            targets.len(),
            expected_len,
            "wrapper_targets() has {} entries but expected {} \
             (KNOWN={} minus META={})",
            targets.len(),
            expected_len,
            KNOWN_SUBCOMMANDS.len(),
            META_SUBCOMMANDS.len()
        );
    }

    /// is_meta_subcommand() returns true for every meta subcommand.
    #[test]
    fn test_is_meta_subcommand_for_all_meta() {
        for &meta in META_SUBCOMMANDS {
            assert!(
                is_meta_subcommand(meta),
                "is_meta_subcommand('{meta}') returned false — must return true"
            );
        }
    }

    /// is_meta_subcommand() returns false for known tool wrappers.
    #[test]
    fn test_is_meta_subcommand_false_for_tool_wrappers() {
        for &name in &["git", "cargo", "npm", "grep", "find"] {
            assert!(
                !is_meta_subcommand(name),
                "is_meta_subcommand('{name}') returned true — tool wrappers must return false"
            );
        }
    }

    /// META_SUBCOMMANDS must remain sorted so that `is_meta_subcommand` can use
    /// binary search instead of a linear scan.
    #[test]
    fn test_meta_subcommands_are_sorted() {
        let mut sorted = META_SUBCOMMANDS.to_vec();
        sorted.sort_unstable();
        assert_eq!(
            META_SUBCOMMANDS,
            sorted.as_slice(),
            "META_SUBCOMMANDS is not sorted — binary_search in is_meta_subcommand() requires \
             the array to be in ascending lexicographic order"
        );
    }

    /// KNOWN_SUBCOMMANDS must remain sorted so that `is_known_subcommand` can use
    /// binary search instead of a linear scan.
    #[test]
    fn test_known_subcommands_are_sorted() {
        let mut sorted = KNOWN_SUBCOMMANDS.to_vec();
        sorted.sort_unstable();
        assert_eq!(
            KNOWN_SUBCOMMANDS,
            sorted.as_slice(),
            "KNOWN_SUBCOMMANDS is not sorted — binary_search in is_known_subcommand() requires \
             the array to be in ascending lexicographic order"
        );
    }

    // ========================================================================
    // READ_ONLY_SUBCOMMANDS tests
    // ========================================================================

    /// READ_ONLY_SUBCOMMANDS must remain sorted so that `is_read_only` can use
    /// binary search instead of a linear scan.
    #[test]
    fn test_read_only_subcommands_are_sorted() {
        let mut sorted = READ_ONLY_SUBCOMMANDS.to_vec();
        sorted.sort_unstable();
        assert_eq!(
            READ_ONLY_SUBCOMMANDS,
            sorted.as_slice(),
            "READ_ONLY_SUBCOMMANDS is not sorted — binary_search in is_read_only() requires \
             the array to be in ascending lexicographic order"
        );
    }

    /// Every entry in READ_ONLY_SUBCOMMANDS must be in KNOWN_SUBCOMMANDS.
    #[test]
    fn test_read_only_subcommands_are_in_known_subcommands() {
        for &name in READ_ONLY_SUBCOMMANDS {
            assert!(
                is_known_subcommand(name),
                "READ_ONLY_SUBCOMMANDS entry '{name}' is not in KNOWN_SUBCOMMANDS — \
                 every read-only entry must also be a known subcommand"
            );
        }
    }

    /// READ_ONLY_SUBCOMMANDS must be a subset of wrapper_targets(): read-only
    /// tools must be real external-tool wrappers, not meta/management commands.
    #[test]
    fn test_read_only_subcommands_are_subset_of_wrapper_targets() {
        let targets = wrapper_targets();
        for &name in READ_ONLY_SUBCOMMANDS {
            assert!(
                targets.contains(&name),
                "READ_ONLY_SUBCOMMANDS entry '{name}' is not in wrapper_targets() — \
                 all read-only subcommands must be external-tool wrappers"
            );
        }
    }

    /// Pin test: READ_ONLY_SUBCOMMANDS must equal exactly these 6 tools.
    ///
    /// Any future addition must be accompanied by a deliberate test edit,
    /// preventing silent formula drift.
    #[test]
    fn test_read_only_subcommands_exact_contents() {
        assert_eq!(
            READ_ONLY_SUBCOMMANDS,
            &["df", "diff", "du", "grep", "ls", "wc"],
            "READ_ONLY_SUBCOMMANDS must equal exactly the declared 6-tool set; \
             update this test intentionally if adding a new read-only tool"
        );
    }

    /// A seeded prefix entry (`Bash(skim <tool>:*)`) does not bound the
    /// arguments, so a tool with an option that writes a file or starts a
    /// program that the caller names must never be in READ_ONLY_SUBCOMMANDS.
    /// These wrapped tools have such options.
    #[test]
    fn test_read_only_subcommands_exclude_tools_with_non_read_only_options() {
        for tool in ["find", "rg", "tree"] {
            assert!(
                !READ_ONLY_SUBCOMMANDS.contains(&tool),
                "'{tool}' has an option that is not read-only; \
                 it must not be in READ_ONLY_SUBCOMMANDS"
            );
        }
    }

    /// is_read_only returns true for each declared entry.
    #[test]
    fn test_is_read_only_true_for_declared_entries() {
        for &name in READ_ONLY_SUBCOMMANDS {
            assert!(
                is_read_only(name),
                "is_read_only('{name}') returned false — must return true for every declared entry"
            );
        }
    }

    /// is_read_only returns false for write-capable tools and meta subcommands.
    #[test]
    fn test_is_read_only_false_for_write_tools() {
        for &name in &["git", "cargo", "npm", "init", "rewrite", "psql", "docker"] {
            assert!(
                !is_read_only(name),
                "is_read_only('{name}') returned true — write-capable tools must return false"
            );
        }
    }

    // ========================================================================
    // proxy feature-gate invariant test (#352)
    // ========================================================================

    /// `proxy` must be in KNOWN_SUBCOMMANDS and META_SUBCOMMANDS together, or in
    /// neither. A META-only mis-gate would create a bogus `~/.skim/bin/proxy`
    /// wrapper symlink at `skim init --wrappers` time (since wrapper_targets()
    /// = KNOWN − META, a META-only entry would appear in KNOWN and therefore in
    /// wrapper_targets). The assertion is meaningful in BOTH feature configs:
    /// - proxy feature ON: both return true → equal.
    /// - proxy feature OFF: both return false → equal.
    ///
    /// A mis-gate (one true, one false) fails immediately in either config.
    ///
    /// The second assertion guards against proxy ever becoming a PATH-wrapper
    /// target, which would cause `skim init --wrappers` to create a confusing
    /// recursive `~/.skim/bin/proxy` → skim symlink.
    #[test]
    fn test_proxy_registry_entries_gated_as_a_pair() {
        assert_eq!(
            is_known_subcommand("proxy"),
            is_meta_subcommand("proxy"),
            "proxy must be in KNOWN and META together (both under the `proxy` feature, or neither); \
             a META-only mis-gate leaks proxy into wrapper_targets() and creates a bogus symlink"
        );
        assert!(
            !wrapper_targets().contains(&"proxy"),
            "proxy must never be a wrapper target — it is a meta/management subcommand, not an \
             external tool"
        );
    }
}
