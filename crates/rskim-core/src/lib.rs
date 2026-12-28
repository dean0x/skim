//! Skim Core - Smart code reading and transformation library
//!
//! # Overview
//!
//! `skim-core` is a pure library for transforming source code by stripping
//! implementation details while preserving structure, signatures, and types.
//! Optimized for AI/LLM context windows.
//!
//! # Architecture
//!
//! **IMPORTANT: This is a LIBRARY with NO I/O.**
//! - Accepts `&str` (source code), not file paths
//! - Returns `Result<String>`, not stdout writes
//! - Pure transformations, no side effects
//!
//! CLI/SDK/MCP interfaces handle I/O separately.
//!
//! # Example
//!
//! ```no_run
//! use rskim_core::{transform, Language, Mode};
//!
//! let source = "function add(a: number, b: number) { return a + b; }";
//! let result = transform(source, Language::TypeScript, Mode::Structure)?;
//!
//! // Result: "function add(a: number, b: number) {...}"
//! # Ok::<(), rskim_core::SkimError>(())
//! ```
//!
//! # API Stability
//!
//! As of v1.0.0, all publicly exported types and functions are considered stable.
//! Breaking changes will follow semver (major version bump).
//!
//! # Design Principles
//!
//! 1. **Zero-copy where possible** - Use `&str` slices, avoid allocations
//! 2. **Result types everywhere** - NO panics (enforced by clippy)
//! 3. **Dependency injection** - NO global state
//! 4. **Type-first** - Complete type schema before implementation

// Public API — stable as of v1.0.0
pub use types::{Language, Mode, Parser, Result, SkimError, TransformConfig, TransformResult};

pub use ast_walk::{
    AST_SIZE_LIMIT_DEFAULT, AstWalkConfig, AstWalkIter, AstWalkNode, ast_size_limit,
};

pub use decl::{
    DeclScan, Declaration, declarations, enclosing_declaration, is_function_variable,
    scan_top_level_declarations,
};
pub use macro_items::{MacroItemCall, MacroItemParse, parse_macro_items};
pub use markdown_section::{MarkdownSectionEnd, markdown_search_sections, markdown_sections};
pub use parser::grammar_limits::MARKDOWN_NESTING_WHAT;

/// Elision-marker vocabulary shared with the CLI so every truncation path
/// spells the marker the same way (ADR-011 class 1).
pub use transform::utils::{ElidedSide, elision_marker_line, get_comment_prefix};

/// Simple line-bound enforcement shared with the CLI post-guardrail path.
///
/// Exported so `rskim` can delegate its post-guardrail truncation to the same
/// literal-aware arithmetic used inside the core transform, satisfying PF-033
/// (one spelling of the bound, in one place) and inheriting the ADR-016 N=1
/// carve-out, the source-space elision count (ADR-017), and the #511
/// literal-aware pull-back for free.
pub use transform::truncate::{
    TruncationCountSource, last_lines_window, simple_last_line_truncate,
    simple_last_line_truncate_with_start, simple_line_truncate,
};

/// Return the structural priority of a tree-sitter node kind (1–5).
///
/// The declaration rule (`decl.rs`) uses it to tell a declaration kind from a
/// container kind for languages without their own table. The `skim search`
/// classifier uses it to tell code nodes (priority 3 and up) from other nodes.
/// Priority 5 = type definitions, 4 = function signatures, 3 = import/export,
/// 2 = class/module containers, 1 = everything else (including unknown kinds).
///
/// # Examples
///
/// ```
/// assert_eq!(rskim_core::node_kind_priority("struct_item"), 5);
/// assert_eq!(rskim_core::node_kind_priority("function_item"), 4);
/// assert_eq!(rskim_core::node_kind_priority("import_statement"), 3);
/// assert_eq!(rskim_core::node_kind_priority("unknown_xyz"), 1);
/// ```
#[must_use]
pub fn node_kind_priority(kind: &str) -> u8 {
    transform::utils::node_kind_info(kind).1
}

pub mod ast_walk;
mod decl;
mod macro_items;
mod markdown_section;
mod parser;
mod transform;
mod types;

// NOTE: Caching is implemented at the CLI layer (rskim binary), not in the core library.
// The core library remains pure and I/O-free.
// See: crates/rskim/src/cache.rs for the caching implementation.

// ============================================================================
// Public API - Core Transformation Functions
// ============================================================================

/// Transform source code based on mode
///
/// This is the PRIMARY function for transformation.
///
/// # Arguments
///
/// * `source` - Source code as string slice (zero-copy)
/// * `language` - Programming language for parsing
/// * `mode` - Transformation mode (Structure, Signatures, Types, Full, Minimal, Pseudo)
///
/// # Returns
///
/// Transformed source code as `String`, or error if parsing fails.
///
/// # Performance
///
/// Target: <50ms for 1000-line files
/// - Parse: ~5-10ms (tree-sitter)
/// - Transform: ~10-20ms (AST traversal)
/// - String building: ~5-10ms
///
/// # Errors
///
/// - `SkimError::ParseError` - tree-sitter failed to parse
/// - `SkimError::TreeSitterError` - Grammar loading failed
///
/// # Examples
///
/// ```no_run
/// use rskim_core::{transform, Language, Mode};
///
/// let typescript = "function greet(name: string) { console.log(`Hello, ${name}`); }";
/// let result = transform(typescript, Language::TypeScript, Mode::Structure)?;
///
/// assert!(result.contains("function greet(name: string)"));
/// assert!(!result.contains("console.log"));
/// # Ok::<(), rskim_core::SkimError>(())
/// ```
pub fn transform(source: &str, language: Language, mode: Mode) -> Result<String> {
    // ARCHITECTURE: Use default config for simple API
    transform_with_config(source, language, &TransformConfig::with_mode(mode))
}

/// Transform source code with custom configuration
///
/// Advanced API that accepts full configuration struct.
///
/// # Arguments
///
/// * `source` - Source code as string slice
/// * `language` - Programming language
/// * `config` - Full transformation configuration
///
/// # Examples
///
/// ```no_run
/// use rskim_core::{transform_with_config, Language, Mode, TransformConfig};
///
/// let config = TransformConfig::with_mode(Mode::Signatures)
///     .preserve_comments(false);
///
/// let result = transform_with_config("fn main() {}", Language::Rust, &config)?;
/// # Ok::<(), rskim_core::SkimError>(())
/// ```
pub fn transform_with_config(
    source: &str,
    language: Language,
    config: &TransformConfig,
) -> Result<String> {
    // ARCHITECTURE: Language encapsulates parsing strategy (tree-sitter vs serde_json)
    // This eliminates special-case conditionals - each language handles its own parsing
    let (content, _has_errors) = language.transform_source(source, config)?;
    Ok(content)
}

/// Transform source code and return both content and parse quality flag
///
/// Like `transform_with_config` but also returns whether the parser encountered
/// syntax errors. Callers can use this to determine the `parse_tier`:
/// - `Mode::Full` → "passthrough" (no transformation applied)
/// - `has_errors == true` → "degraded" (syntax errors present)
/// - `has_errors == false` → "full" (clean parse)
///
/// # Examples
///
/// ```no_run
/// use rskim_core::{transform_with_quality, Language, Mode, TransformConfig};
///
/// let config = TransformConfig::with_mode(Mode::Structure);
/// let (content, has_errors) = transform_with_quality("fn main() {}", Language::Rust, &config)?;
/// assert!(!has_errors);
/// # Ok::<(), rskim_core::SkimError>(())
/// ```
pub fn transform_with_quality(
    source: &str,
    language: Language,
    config: &TransformConfig,
) -> Result<(String, bool)> {
    language.transform_source(source, config)
}

/// Transform source code and return content, parse quality flag, source line map, and degraded flag.
///
/// Like `transform_with_quality` but also returns a source line map when
/// `config.line_numbers` is true. The source line map maps each output line index
/// (0-based) to its 1-indexed source line number. A value of `0` in the map
/// indicates an omission/truncation marker with no line number annotation.
///
/// The `degraded` flag is `true` if a size or nesting cap makes the transform return raw text.
/// In that case, the configured line limits still apply.
/// Callers should record the tier as "degraded", not "full".
/// Emit a debug notice for a lossless fallback only under `SKIM_DEBUG=1`.
///
/// When `config.line_numbers` is false, `source_line_map` is `None`.
///
/// # Source Line Map Semantics
///
/// - **Full mode**: identity map — output line N maps to source line N
/// - **Structure mode**: verbatim-copied lines map to their source line;
///   the `{...}` replacement stays on the function signature line
/// - **Signatures mode**: each signature's output lines map to consecutive
///   source lines starting from `node.start_position().row + 1`
/// - **Types mode**: same as signatures mode
/// - **Minimal mode**: heuristic text-matching to source lines
/// - **Pseudo mode**: heuristic text-matching to source lines
/// - **Serde-based (JSON/YAML/TOML) non-full modes**: `None` (restructured output)
///
/// # CLI Integration
///
/// The CLI (`rskim` binary) uses this function to obtain the line map, then formats
/// the output as `{source_line}\t{content}` for lines with non-zero map values.
/// See `crates/rskim/src/format.rs` for the formatting function.
///
/// # Examples
///
/// ```no_run
/// use rskim_core::{transform_with_line_map, Language, Mode, TransformConfig};
///
/// let config = TransformConfig::with_mode(Mode::Full).with_line_numbers(true);
/// let (content, has_errors, line_map, _degraded) =
///     transform_with_line_map("fn main() {}\nfn foo() {}", Language::Rust, &config)?;
/// let map = line_map.unwrap();
/// assert_eq!(map[0], 1); // First output line → source line 1
/// assert_eq!(map[1], 2); // Second output line → source line 2
/// # Ok::<(), rskim_core::SkimError>(())
/// ```
pub fn transform_with_line_map(
    source: &str,
    language: Language,
    config: &TransformConfig,
) -> Result<(String, bool, Option<Vec<usize>>, bool)> {
    language.transform_source_with_line_map(source, config)
}

/// Transform source code read from the file at `path`, and return the same
/// tuple as [`transform_with_line_map`].
///
/// `language` always sets the language of the transform: the path never
/// changes it. The path only picks the grammar where one language has two. A
/// `.tsx` path parses [`Language::TypeScript`] with the TSX grammar, so JSX does
/// not hide the declarations after it. Every other pair of language and path
/// gives the same bytes as [`transform_with_line_map`]. The file is never read
/// from disk.
///
/// # Errors
///
/// All errors from [`transform_with_line_map`].
///
/// # Examples
///
/// ```
/// use rskim_core::{transform_with_line_map_for_path, Language, Mode, TransformConfig};
/// use std::path::Path;
///
/// let source = "const banner = <b>hi</b>;\nfunction App() { return banner; }\n";
/// let config = TransformConfig::with_mode(Mode::Structure);
/// let (content, has_errors, _line_map, _degraded) = transform_with_line_map_for_path(
///     source,
///     Language::TypeScript,
///     Path::new("app.tsx"),
///     &config,
/// )?;
/// assert!(!has_errors);
/// assert!(content.contains("function App()"));
/// # Ok::<(), rskim_core::SkimError>(())
/// ```
pub fn transform_with_line_map_for_path(
    source: &str,
    language: Language,
    path: &std::path::Path,
    config: &TransformConfig,
) -> Result<(String, bool, Option<Vec<usize>>, bool)> {
    language.transform_source_with_line_map_for_extension(
        source,
        config,
        types::grammar_extension(path),
    )
}

/// How many declarations two views of one file keep (#683).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeptDeclarations {
    /// One per signature in the signatures view.
    pub signatures: usize,
    /// One per type definition in the types view.
    pub types: usize,
}

/// Count the declarations that the signatures view and the types view of
/// `source` keep. The step-down of a bounded read uses the counts to choose
/// between the two views when both fit.
///
/// `path` picks the grammar, as in [`transform_with_line_map_for_path`]. The
/// file is never read from disk.
///
/// Returns `None` for JSON, YAML and TOML (their views are the same), and when
/// the source cannot be parsed or a transform stops at a size limit. A caller
/// then keeps the mode order.
///
/// # Examples
///
/// ```
/// use rskim_core::{kept_declarations, Language};
/// use std::path::Path;
///
/// let source = "interface A { a: number }\ninterface B { b: number }\nfunction f() {}\n";
/// let kept = kept_declarations(source, Language::TypeScript, Path::new("m.ts")).unwrap();
/// assert_eq!((kept.signatures, kept.types), (1, 2));
/// ```
pub fn kept_declarations(
    source: &str,
    language: Language,
    path: &std::path::Path,
) -> Option<KeptDeclarations> {
    if language.is_serde_based() {
        return None;
    }
    let mut parser = Parser::new_for_extension(language, types::grammar_extension(path)).ok()?;
    let tree = parser.parse(source).ok()?;
    let (signatures, types) = transform::kept_declaration_counts(source, &tree, language).ok()?;
    Some(KeptDeclarations { signatures, types })
}

/// Transform source code with automatic language detection from file path
///
/// Convenience function that detects language from file extension. The path
/// also picks the grammar, as in [`transform_with_line_map_for_path`]: a
/// `.tsx` path parses with the TSX grammar.
///
/// # Arguments
///
/// * `source` - Source code as string slice
/// * `path` - File path for language and grammar detection (NOT read from disk)
/// * `mode` - Transformation mode
///
/// # Errors
///
/// - `SkimError::UnsupportedLanguage` - Could not detect language from path
/// - All errors from `transform()`
///
/// # Examples
///
/// ```no_run
/// use rskim_core::{transform_auto, Mode};
/// use std::path::Path;
///
/// let source = "def hello(): pass";
/// let path = Path::new("script.py");
/// let result = transform_auto(source, path, Mode::Structure)?;
/// # Ok::<(), rskim_core::SkimError>(())
/// ```
pub fn transform_auto(source: &str, path: &std::path::Path, mode: Mode) -> Result<String> {
    transform_auto_with_config(source, path, &TransformConfig::with_mode(mode))
}

/// Transform source code with automatic language detection and custom configuration
///
/// Convenience function that detects language from file extension and applies
/// the provided configuration. Useful for applying max_lines truncation with
/// auto-detected language. The path also picks the grammar, as in
/// [`transform_with_line_map_for_path`]: a `.tsx` path parses with the TSX
/// grammar.
///
/// # Arguments
///
/// * `source` - Source code as string slice
/// * `path` - File path for language and grammar detection (NOT read from disk)
/// * `config` - Full transformation configuration
///
/// # Errors
///
/// - `SkimError::UnsupportedLanguage` - Could not detect language from path
/// - All errors from `transform_with_config()`
///
/// # Examples
///
/// ```no_run
/// use rskim_core::{transform_auto_with_config, Mode, TransformConfig};
/// use std::path::Path;
///
/// let config = TransformConfig::with_mode(Mode::Structure)
///     .with_max_lines(50);
///
/// let source = "def hello(): pass";
/// let path = Path::new("script.py");
/// let result = transform_auto_with_config(source, path, &config)?;
/// # Ok::<(), rskim_core::SkimError>(())
/// ```
pub fn transform_auto_with_config(
    source: &str,
    path: &std::path::Path,
    config: &TransformConfig,
) -> Result<String> {
    let language = Language::from_path(path)
        .ok_or_else(|| SkimError::UnsupportedLanguage(path.to_path_buf()))?;

    let (content, _has_errors, _line_map, _degraded) =
        transform_with_line_map_for_path(source, language, path, config)?;
    Ok(content)
}

/// Transform source code with full result metadata
///
/// Returns `TransformResult` with optional token counts and timing.
/// Useful for benchmarking and analysis.
///
/// # Phase 3 Feature
///
/// Token counting requires `token-counting` feature flag.
///
/// # Examples
///
/// ```no_run
/// use rskim_core::{transform_detailed, Language, Mode};
///
/// let result = transform_detailed("code", Language::Python, Mode::Structure)?;
///
/// println!("Transformed: {}", result.content);
/// if let Some(reduction) = result.reduction_percentage() {
///     println!("Token reduction: {:.1}%", reduction);
/// }
/// # Ok::<(), rskim_core::SkimError>(())
/// ```
pub fn transform_detailed(source: &str, language: Language, mode: Mode) -> Result<TransformResult> {
    let start = std::time::Instant::now();

    let content = transform(source, language, mode)?;

    let duration_ms = start.elapsed().as_millis() as u64;

    Ok(TransformResult {
        content,
        original_tokens: None, // Token counting is performed at the CLI layer (see rskim/src/tokens.rs)
        transformed_tokens: None, // Token counting is performed at the CLI layer (see rskim/src/tokens.rs)
        duration_ms: Some(duration_ms),
    })
}

// ============================================================================
// Token Budget Truncation
// ============================================================================

/// Truncate transformed output to fit within a token budget
///
/// Uses binary search to find the maximum number of lines that fit
/// within the budget, then appends a language-appropriate omission marker.
/// If the text already fits, it is returned unchanged.
///
/// # Arguments
/// * `text` - Previously transformed output to truncate
/// * `language` - Language for comment syntax in omission markers
/// * `token_budget` - Maximum number of tokens allowed
/// * `count_tokens` - Closure that counts tokens in a string slice
/// * `known_token_count` - Pre-computed token count of `text`, if available.
///   When `Some(count)`, skips the initial full-text tokenization.
///   Pass `None` when the count is unknown.
/// * `elision_hint` - Optional remedy clause appended to the omission marker
///   (B5 / ADR-011 class 1). Pass `None` for CLI-agnostic library use.
///   The CLI passes `Some("SKIM_PASSTHROUGH=1 for full output")`.
///
/// # Returns
/// Text fitting within the token budget, with omission marker if truncated.
/// Output fits the budget whenever at least one content line fits together
/// with the marker. If no content line fits, the compact omission marker
/// line (no hint) is returned on its own — this may exceed a budget smaller
/// than the marker itself. An empty string is never returned for non-empty
/// input (ADR-011 class 1 / #317, ADR-016). Callers that must never exceed
/// the budget should treat "output is exactly the marker line" as the signal.
///
/// # Literal boundaries (#511)
///
/// After the budget search converges, if the last retained line ends inside a
/// multi-line string literal or a Markdown fenced code block, the cut is pulled
/// back to that literal's opening line. The pull-back only removes content lines,
/// so the token budget established by the search still holds and no line is
/// re-counted. If pulling back would leave zero content lines (the literal opens
/// on the first line of the text), the compact marker carries a
/// "cut inside a string literal" or "cut inside a code fence" clause to disclose
/// the unavoidable cut. The omitted-line count in the marker is in source lines.
///
/// # Breaking change (this branch)
///
/// A 7th parameter `source_line_count: Option<usize>` was added (reliability-8).
/// Pass `None` to keep the previous behaviour: the omitted-line count in the marker
/// is derived from `text.lines().count()`.  Pass `Some(k)` when the caller knows
/// the original source-file line count — e.g. when `--max-lines` has already been
/// applied and `text` contains a synthetic elision marker that would otherwise be
/// counted as a real source line.
///
/// # Examples
///
/// ```
/// use rskim_core::{truncate_to_token_budget, Language};
///
/// let output = "line 1\nline 2\nline 3\nline 4\nline 5";
/// let word_count = |s: &str| -> usize { s.split_whitespace().count() };
/// let truncated = truncate_to_token_budget(output, Language::TypeScript, 5, word_count, None, None, None)?;
/// # Ok::<(), rskim_core::SkimError>(())
/// ```
pub fn truncate_to_token_budget<F>(
    text: &str,
    language: Language,
    token_budget: usize,
    count_tokens: F,
    known_token_count: Option<usize>,
    elision_hint: Option<&str>,
    source_line_count: Option<usize>,
) -> Result<String>
where
    F: Fn(&str) -> usize,
{
    transform::truncate::truncate_to_token_budget(
        text,
        language,
        token_budget,
        count_tokens,
        known_token_count,
        elision_hint,
        source_line_count,
    )
}

/// Cut a view to a measured budget with an explicit omission-count coordinate space.
///
/// `measure` and `budget` must use the same unit. `known_count` can supply the
/// full view's measurement. Selection and literal pull-back use view lines.
/// The marker uses source lines for `SourceTotal` and `LineMap`, or view lines
/// for `ViewLines`. A map too short for the kept prefix falls back to view lines;
/// debug builds assert that the map covers the kept prefix.
/// Marker text, compact-marker rules and newline preservation match
/// [`truncate_to_token_budget`].
pub fn truncate_with_count_source<F>(
    text: &str,
    language: Language,
    budget: usize,
    measure: F,
    known_count: Option<usize>,
    elision_hint: Option<&str>,
    count_source: TruncationCountSource<'_>,
) -> Result<String>
where
    F: Fn(&str) -> usize,
{
    transform::truncate::truncate_with_count_source(
        text,
        language,
        budget,
        measure,
        known_count,
        elision_hint,
        count_source,
    )
}

// ============================================================================
// Language Detection Utilities
// ============================================================================

/// Detect language from file extension
///
/// # Examples
///
/// ```
/// use rskim_core::{detect_language, Language};
///
/// assert_eq!(detect_language("ts"), Some(Language::TypeScript));
/// assert_eq!(detect_language("py"), Some(Language::Python));
/// assert_eq!(detect_language("unknown"), None);
/// ```
pub fn detect_language(extension: &str) -> Option<Language> {
    Language::from_extension(extension)
}

/// Detect language from file path
///
/// # Examples
///
/// ```
/// use rskim_core::{detect_language_from_path, Language};
/// use std::path::Path;
///
/// let path = Path::new("src/main.rs");
/// assert_eq!(detect_language_from_path(path), Some(Language::Rust));
/// ```
pub fn detect_language_from_path(path: &std::path::Path) -> Option<Language> {
    Language::from_path(path)
}

// ============================================================================
// Version Information
// ============================================================================

/// Get library version
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Get list of supported languages
pub fn supported_languages() -> &'static [Language] {
    &[
        Language::TypeScript,
        Language::JavaScript,
        Language::Python,
        Language::Rust,
        Language::Go,
        Language::Java,
        Language::Markdown,
        Language::Json,
        Language::Yaml,
        Language::C,
        Language::Cpp,
        Language::Toml,
        Language::CSharp,
        Language::Ruby,
        Language::Sql,
        Language::Kotlin,
        Language::Swift,
        Language::Bash,
    ]
}

// ============================================================================
// Module Tests
// ============================================================================

#[cfg(test)]
#[allow(clippy::expect_used)] // Allow expect in tests - it's acceptable for test code to panic on unexpected errors
mod tests {
    use super::*;

    #[test]
    fn test_version() {
        assert!(!version().is_empty());
    }

    #[test]
    fn test_supported_languages() {
        assert_eq!(supported_languages().len(), 18);
        assert!(supported_languages().contains(&Language::Markdown));
        assert!(supported_languages().contains(&Language::Json));
        assert!(supported_languages().contains(&Language::Yaml));
    }

    #[test]
    fn test_detect_language() {
        assert_eq!(detect_language("ts"), Some(Language::TypeScript));
        assert_eq!(detect_language("unknown"), None);
    }

    // ========================================================================
    // transform_with_quality tests (B3)
    // ========================================================================

    #[test]
    fn test_transform_source_has_errors_false() {
        // Valid TypeScript source should parse without errors
        let source = "function add(a: number, b: number): number { return a + b; }";
        let config = TransformConfig::with_mode(Mode::Structure);
        let (content, has_errors) = Language::TypeScript
            .transform_source(source, &config)
            .expect("valid TypeScript should transform without failure");
        assert!(
            !has_errors,
            "valid TypeScript source should have has_errors=false"
        );
        assert!(
            content.contains("function add"),
            "output should preserve signature"
        );
    }

    #[test]
    fn test_transform_source_has_errors_true() {
        // Broken Rust syntax should trigger has_errors=true
        let source = "fn broken {{ this is not valid rust";
        let config = TransformConfig::with_mode(Mode::Structure);
        let (_, has_errors) = Language::Rust
            .transform_source(source, &config)
            .expect("tree-sitter is error-tolerant and should not fail outright");
        assert!(has_errors, "broken Rust syntax should have has_errors=true");
    }

    #[test]
    fn test_transform_with_quality_valid_source() {
        let source = "function greet(name: string): void { console.log(name); }";
        let config = TransformConfig::with_mode(Mode::Structure);
        let (content, has_errors) = transform_with_quality(source, Language::TypeScript, &config)
            .expect("transform_with_quality should succeed for valid TypeScript");
        assert!(!has_errors, "valid source should have has_errors=false");
        assert!(
            content.contains("function greet"),
            "output should preserve signature"
        );
    }

    #[test]
    fn test_transform_with_quality_broken_source() {
        let source = "fn broken {{ this is not valid rust";
        let config = TransformConfig::with_mode(Mode::Structure);
        let (_content, has_errors) = transform_with_quality(source, Language::Rust, &config)
            .expect("transform_with_quality should not fail outright on broken source");
        assert!(has_errors, "broken syntax should have has_errors=true");
    }

    #[test]
    fn test_transform_with_quality_json_no_errors() {
        // JSON uses serde parser — always reports no parse errors on success
        let source = r#"{"key": "value", "n": 42}"#;
        let config = TransformConfig::with_mode(Mode::Structure);
        let (_content, has_errors) = transform_with_quality(source, Language::Json, &config)
            .expect("valid JSON should transform without failure");
        assert!(
            !has_errors,
            "serde-based JSON should always report has_errors=false"
        );
    }

    #[test]
    fn test_transform_with_quality_full_mode_no_errors() {
        // Full mode is passthrough for all languages — always no errors
        let source = "fn broken {{ this is not valid rust";
        let config = TransformConfig::with_mode(Mode::Full);
        let (content, has_errors) = transform_with_quality(source, Language::Rust, &config)
            .expect("Full mode passthrough should always succeed");
        assert!(
            !has_errors,
            "Full mode (passthrough) should always report has_errors=false"
        );
        assert_eq!(content, source, "Full mode should return source unchanged");
    }
}
