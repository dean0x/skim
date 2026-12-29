//! Core type definitions for Skim
//!
//! ARCHITECTURE: This module defines ALL types used across the library.
//! Design principle: Type-first development with explicit error handling.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};
use thiserror::Error;

// ============================================================================
// Language Support
// ============================================================================

/// Supported programming languages and markup formats
///
/// ARCHITECTURE: Adding a new language requires:
/// 1. Add variant here
/// 2. Add tree-sitter grammar to Cargo.toml (unless special-cased like JSON)
/// 3. Implement `to_tree_sitter()` mapping (or handle specially like JSON)
/// 4. Add file extension in `from_extension()`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Language {
    TypeScript,
    JavaScript,
    Python,
    Rust,
    Go,
    Java,
    Markdown,
    Json,
    Yaml,
    C,
    Cpp,
    Toml,
    CSharp,
    Ruby,
    Sql,
    Kotlin,
    Swift,
    Bash,
}

/// The 1-indexed SOURCE line that the `--last-lines` window's first OUTPUT line
/// puts on screen, read off the transform's own line map.
///
/// `line_map[i]` is the source line of pre-truncation output line `i`, with `0`
/// meaning "this output line annotates no source line" -- a synthetic separator,
/// or a line a producer's map never described. Scanning forward from `start` for
/// the first non-zero entry is therefore exactly right for a positional claim:
/// if the window opens on a synthetic line, the first source line the reader can
/// actually SEE is the next annotated one, and everything above that line is
/// above the window.
///
/// `None` means the map cannot answer (absent, or no annotated line at or after
/// `start`). The caller must then fall back rather than invent a source-space
/// number -- a fabricated positional claim is worse than the wrong-but-documented
/// arithmetic it would replace (ADR-011 class 1: the count is a claim about the
/// user's file, not a spare slot to fill).
fn window_first_source_line(line_map: Option<&[usize]>, start: usize) -> Option<usize> {
    line_map?
        .get(start..)?
        .iter()
        .copied()
        .find(|&source_line| source_line > 0)
}

impl Language {
    /// Detect language from file extension
    ///
    /// # Examples
    /// ```
    /// use std::path::Path;
    /// use rskim_core::Language;
    ///
    /// assert_eq!(Language::from_extension("ts"), Some(Language::TypeScript));
    /// assert_eq!(Language::from_extension("py"), Some(Language::Python));
    /// assert_eq!(Language::from_extension("sh"), Some(Language::Bash));
    /// assert_eq!(Language::from_extension("unknown"), None);
    /// ```
    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext {
            "ts" | "tsx" | "mts" | "cts" => Some(Self::TypeScript),
            "js" | "jsx" | "cjs" | "mjs" => Some(Self::JavaScript),
            "py" | "pyi" => Some(Self::Python),
            "rs" => Some(Self::Rust),
            "go" => Some(Self::Go),
            "java" => Some(Self::Java),
            "md" | "markdown" => Some(Self::Markdown),
            "json" => Some(Self::Json),
            "yaml" | "yml" => Some(Self::Yaml),
            // NOTE: .h files default to C, which is the more common case.
            // C++ headers typically use .hpp/.hxx/.hh extensions.
            // For .h files containing C++ code, use --language cpp to override.
            "c" | "h" => Some(Self::C),
            "cpp" | "cc" | "cxx" | "hpp" | "hxx" | "hh" => Some(Self::Cpp),
            "toml" => Some(Self::Toml),
            "cs" => Some(Self::CSharp),
            "rb" => Some(Self::Ruby),
            "sql" => Some(Self::Sql),
            "kt" | "kts" => Some(Self::Kotlin),
            "swift" => Some(Self::Swift),
            "sh" | "bash" => Some(Self::Bash),
            _ => None,
        }
    }

    /// Detect language from a shebang line (first line of a file).
    ///
    /// Handles the common forms:
    /// - `#!/bin/bash`, `#!/bin/sh`, `#!/usr/bin/env bash`
    /// - `#!/usr/bin/env -S bash -x` (env with flags)
    /// - CRLF-tolerant (trailing `\r` stripped)
    ///
    /// Only called for unknown-extension files; the known-extension hot path
    /// is unaffected (startup <10ms guarantee preserved).
    ///
    /// # Examples
    /// ```
    /// use rskim_core::Language;
    ///
    /// assert_eq!(Language::from_shebang("#!/bin/bash"), Some(Language::Bash));
    /// assert_eq!(Language::from_shebang("#!/usr/bin/env python3"), Some(Language::Python));
    /// assert_eq!(Language::from_shebang("#!/usr/bin/env node"), Some(Language::JavaScript));
    /// assert_eq!(Language::from_shebang("# plain comment"), None);
    /// ```
    pub fn from_shebang(first_line: &str) -> Option<Self> {
        // CRLF-tolerant: strip trailing \r before processing
        let line = first_line.trim_end_matches('\r');
        let after_shebang = line.strip_prefix("#!")?;

        // Tokenise the interpreter line. Example forms:
        //   /bin/bash
        //   /usr/bin/env bash
        //   /usr/bin/env -S bash -x
        let words: Vec<&str> = after_shebang.split_whitespace().collect();
        if words.is_empty() {
            return None;
        }

        let interpreter = if std::path::Path::new(words[0])
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n == "env")
            .unwrap_or(false)
        {
            // env: skip option-like words (starting with '-'), take first non-option arg
            words
                .iter()
                .skip(1)
                .find(|w| !w.starts_with('-'))
                .copied()
                .unwrap_or("")
        } else {
            // Direct interpreter path: use basename
            std::path::Path::new(words[0])
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
        };

        // Normalise: strip any trailing version digits so python3.12 → python3 → python
        // and bash-5.1 → bash
        let base = interpreter.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');

        match base {
            "sh" | "bash" | "dash" | "zsh" | "ksh" | "mksh" | "fish" => Some(Self::Bash),
            "python" => Some(Self::Python),
            "node" | "nodejs" => Some(Self::JavaScript),
            "ruby" => Some(Self::Ruby),
            _ => None,
        }
    }

    /// Detect language from file path
    ///
    /// # Security
    /// Rejects paths with parent directory traversal components (`..`)
    /// to prevent path traversal attacks in future caching features.
    /// Absolute paths are allowed.
    pub fn from_path(path: &Path) -> Option<Self> {
        use std::path::Component;

        // SECURITY: Reject paths with parent directory traversal
        // Allow absolute paths (RootDir is fine), but reject .. (ParentDir)
        for component in path.components() {
            if matches!(component, Component::ParentDir) {
                return None;
            }
        }

        path.extension()
            .and_then(|ext| ext.to_str())
            .and_then(Self::from_extension)
    }

    /// Get language name for display
    pub fn name(self) -> &'static str {
        match self {
            Self::TypeScript => "TypeScript",
            Self::JavaScript => "JavaScript",
            Self::Python => "Python",
            Self::Rust => "Rust",
            Self::Go => "Go",
            Self::Java => "Java",
            Self::Markdown => "Markdown",
            Self::Json => "JSON",
            Self::Yaml => "YAML",
            Self::C => "C",
            Self::Cpp => "C++",
            Self::Toml => "TOML",
            Self::CSharp => "C#",
            Self::Ruby => "Ruby",
            Self::Sql => "SQL",
            Self::Kotlin => "Kotlin",
            Self::Swift => "Swift",
            Self::Bash => "Bash",
        }
    }

    /// Stable lowercase identifier for this language, safe for serialisation.
    ///
    /// Unlike `format!("{:?}", lang).to_lowercase()`, this is not tied to the
    /// variant name and will not change if variants are renamed.  Follow the
    /// pattern of [`Mode::name`] — one match arm per variant, explicit strings.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::TypeScript => "typescript",
            Self::JavaScript => "javascript",
            Self::Python => "python",
            Self::Rust => "rust",
            Self::Go => "go",
            Self::Java => "java",
            Self::Markdown => "markdown",
            Self::Json => "json",
            Self::Yaml => "yaml",
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::Toml => "toml",
            Self::CSharp => "csharp",
            Self::Ruby => "ruby",
            Self::Sql => "sql",
            Self::Kotlin => "kotlin",
            Self::Swift => "swift",
            Self::Bash => "bash",
        }
    }

    /// Parse the canonical lowercase serialisation string produced by
    /// [`Language::as_str`] back into a [`Language`].
    ///
    /// This is the **exact inverse** of `as_str()` — only the canonical
    /// forms (e.g. `"cpp"`, not `"c++"`) are recognised.  Callers that need
    /// broader matching (path extension, legacy aliases) should fall back to
    /// [`Language::from_path`].
    ///
    /// # Maintenance pairing with `as_str`
    ///
    /// `as_str()` uses a wildcard-free exhaustive `match` (one arm per
    /// variant).  The compiler therefore forces every new `Language` variant
    /// to receive a canonical string there.  **This function must be updated
    /// in the same commit** — the two functions are intentionally co-located
    /// in this file so the pairing is obvious to anyone adding a variant.
    ///
    /// # Examples
    ///
    /// ```
    /// use rskim_core::Language;
    ///
    /// assert_eq!(Language::from_name("rust"), Some(Language::Rust));
    /// assert_eq!(Language::from_name("cpp"),  Some(Language::Cpp));
    /// assert_eq!(Language::from_name("c++"),  None); // alias, not canonical
    /// assert_eq!(Language::from_name("unknown"), None);
    /// ```
    #[must_use]
    pub fn from_name(s: &str) -> Option<Self> {
        // Mirror as_str() 1-to-1: one arm per variant, no aliases.
        // The `_ => None` arm is unavoidable for string matching (strings are
        // not enums), but the listing above it is exhaustive by construction —
        // it must match as_str() exactly.
        match s {
            "typescript" => Some(Self::TypeScript),
            "javascript" => Some(Self::JavaScript),
            "python" => Some(Self::Python),
            "rust" => Some(Self::Rust),
            "go" => Some(Self::Go),
            "java" => Some(Self::Java),
            "markdown" => Some(Self::Markdown),
            "json" => Some(Self::Json),
            "yaml" => Some(Self::Yaml),
            "c" => Some(Self::C),
            "cpp" => Some(Self::Cpp),
            "toml" => Some(Self::Toml),
            "csharp" => Some(Self::CSharp),
            "ruby" => Some(Self::Ruby),
            "sql" => Some(Self::Sql),
            "kotlin" => Some(Self::Kotlin),
            "swift" => Some(Self::Swift),
            _ => None,
        }
    }

    /// Convert to tree-sitter Language
    ///
    /// ARCHITECTURE: This is the ONLY place where tree-sitter grammars are loaded.
    /// Pattern: Lazy loading per language (don't load all grammars upfront).
    ///
    /// # Note on Markdown
    /// tree-sitter-md has two parsers: LANGUAGE (block) and INLINE_LANGUAGE (inline).
    /// We only use LANGUAGE (block parser) since we're extracting headers, not inline formatting.
    ///
    /// # Note on JSON
    /// JSON returns None because it uses serde_json for parsing, not tree-sitter.
    /// JSON transformation is handled separately in the transform layer.
    pub(crate) fn to_tree_sitter(self) -> Option<tree_sitter::Language> {
        match self {
            Self::TypeScript => Some(tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()),
            Self::JavaScript => Some(tree_sitter_javascript::LANGUAGE.into()),
            Self::Python => Some(tree_sitter_python::LANGUAGE.into()),
            Self::Rust => Some(tree_sitter_rust::LANGUAGE.into()),
            Self::Go => Some(tree_sitter_go::LANGUAGE.into()),
            Self::Java => Some(tree_sitter_java::LANGUAGE.into()),
            Self::Markdown => Some(tree_sitter_md::LANGUAGE.into()),
            Self::Json => None, // Uses serde_json, not tree-sitter
            Self::Yaml => None, // Uses serde_yaml_ng, not tree-sitter
            Self::C => Some(tree_sitter_c::LANGUAGE.into()),
            Self::Cpp => Some(tree_sitter_cpp::LANGUAGE.into()),
            Self::Toml => None, // Uses toml crate, not tree-sitter
            Self::CSharp => Some(tree_sitter_c_sharp::LANGUAGE.into()),
            Self::Ruby => Some(tree_sitter_ruby::LANGUAGE.into()),
            Self::Sql => Some(tree_sitter_sequel::LANGUAGE.into()),
            Self::Kotlin => Some(tree_sitter_kotlin_ng::LANGUAGE.into()),
            Self::Swift => Some(tree_sitter_swift::LANGUAGE.into()),
            Self::Bash => Some(tree_sitter_bash::LANGUAGE.into()),
        }
    }

    /// Returns true for languages that use serde-based parsing (JSON, YAML, TOML)
    /// instead of tree-sitter. These languages passthrough in minimal mode.
    pub fn is_serde_based(self) -> bool {
        matches!(self, Self::Json | Self::Yaml | Self::Toml)
    }

    /// Transform source code for this language, returning `(content, has_errors)`.
    ///
    /// `has_errors` is `true` when the tree-sitter parser encountered syntax
    /// errors in the source. For serde-based languages and passthrough paths
    /// (Mode::Full) it is always `false` on success.
    ///
    /// ARCHITECTURE: Delegates to `transform_source_with_line_map`, discarding the
    /// source line map. All branching logic (passthrough detection, serde delegation,
    /// parser creation, max_lines/last_lines truncation) lives in a single place.
    ///
    /// Line-map computation is gated behind `config.line_numbers` OR
    /// `config.last_lines`: with neither set, the delegate skips all line-map
    /// allocation and returns `None` at zero extra cost. Any new line-map logic
    /// added to `transform_source_with_line_map` MUST therefore sit behind one of
    /// those two guards so that callers that need neither pay no overhead.
    ///
    /// `last_lines` is in that gate because the map is an INPUT there, not only a
    /// `-n` output: the tail marker's `(N lines above)` is a positional claim about
    /// the SOURCE, and the map is the only thing that knows which source line the
    /// retained window opens on. Gating the map on `line_numbers` alone made the
    /// honest count reachable only when the caller happened to ask for line numbers,
    /// and silently served the output-space fallback to everyone else (PF-033 rule
    /// 4 -- the coordinate collision this function's `last_lines` branch exists to
    /// remove). The map is still DROPPED before returning when `line_numbers` is
    /// false, so the public contract below is unchanged.
    ///
    /// # Errors
    /// Returns parsing or transformation errors specific to the language.
    pub(crate) fn transform_source(
        self,
        source: &str,
        config: &TransformConfig,
    ) -> Result<(String, bool)> {
        let (content, has_errors, _line_map, _degraded) =
            self.transform_source_with_line_map(source, config)?;
        Ok((content, has_errors))
    }

    /// Transform source code, returning `(content, has_errors, source_line_map, degraded)`.
    ///
    /// Extended version of `transform_source` that also returns a source line map
    /// when `config.line_numbers` is true. The source line map maps each output
    /// line index (0-based) to its 1-indexed source line number; value `0` indicates
    /// an omission/truncation marker with no line number annotation.
    ///
    /// The `degraded` flag is `true` when a structural safety cap was exceeded and
    /// the transform fell back to raw passthrough. Callers may use this to emit
    /// diagnostics (e.g. under `SKIM_DEBUG=1`) or to record the correct parse quality tier.
    ///
    /// When `config.line_numbers` is false, `source_line_map` is `None`.
    ///
    /// # Serde-based languages
    /// - Full mode: identity map
    /// - Other modes: `None` (output is restructured, not a line-for-line mapping)
    ///
    /// # Passthrough (Full mode, all languages)
    /// Always returns identity line map when `config.line_numbers` is true.
    pub(crate) fn transform_source_with_line_map(
        self,
        source: &str,
        config: &TransformConfig,
    ) -> Result<(String, bool, Option<Vec<usize>>, bool)> {
        self.transform_source_with_line_map_for_extension(source, config, "")
    }

    /// [`Self::transform_source_with_line_map`] for source read from a file
    /// with the extension `ext`.
    ///
    /// The extension only picks the tree-sitter grammar, through
    /// [`Parser::new_for_extension`]: `tsx` selects the TSX grammar for
    /// TypeScript. `self` stays the language of the transform. An empty `ext`
    /// gives the grammar of [`Parser::new`], so every other pair gives the same
    /// bytes as before. The passthrough and serde branches return before the
    /// parser exists, so the extension cannot change them.
    pub(crate) fn transform_source_with_line_map_for_extension(
        self,
        source: &str,
        config: &TransformConfig,
        ext: &str,
    ) -> Result<(String, bool, Option<Vec<usize>>, bool)> {
        debug_assert!(
            !(config.max_lines.is_some() && config.last_lines.is_some()),
            "max_lines and last_lines are mutually exclusive"
        );

        // Passthrough: Full mode (all languages) or Minimal/Pseudo for
        // serde-based and Markdown languages (no noise to strip).
        let is_passthrough = config.mode == Mode::Full
            || (matches!(config.mode, Mode::Minimal | Mode::Pseudo)
                && (self.is_serde_based() || self == Self::Markdown));

        if is_passthrough {
            let (content, has_errors, line_map) =
                self.transform_passthrough_with_line_map(source, config)?;
            return Ok((content, has_errors, line_map, false)); // expected passthrough, not degraded
        }

        // Serde-based non-full modes: restructured output, no meaningful source line map.
        // A key-count cap overflow (ComplexityLimit) degrades to passthrough, mirroring the
        // tree-sitter path. (#317: compress, never truncate; if we can't compress, passthrough.)
        if self.is_serde_based() {
            return match self.transform_serde_with_line_map(source, config) {
                Err(e) if e.is_complexity_limit() => {
                    let (content, _has_errors, line_map) =
                        self.transform_passthrough_with_line_map(source, config)?;
                    Ok((content, false, line_map, true)) // degraded: key-count cap hit
                }
                Ok((content, has_errors, line_map)) => Ok((content, has_errors, line_map, false)),
                Err(e) => Err(e),
            };
        }

        // Tree-sitter path (all non-serde languages in Structure/Signatures/Types/Minimal/Pseudo)
        let mut parser = Parser::new_for_extension(self, ext)?;
        let tree = match parser.parse(source) {
            Ok(tree) => tree,
            Err(e) if e.is_complexity_limit() => {
                let (content, _, line_map) =
                    self.transform_passthrough_with_line_map(source, config)?;
                return Ok((content, false, line_map, true));
            }
            Err(e) => return Err(e),
        };
        let parse_errors = tree.root_node().has_error();

        // The tail marker's count is resolved from the transform's own line map
        // (see the `last_lines` branch below), so `--last-lines` needs that map
        // whether or not the caller asked for `-n`. `transform_tree_with_line_map`
        // produces one only when `line_numbers` is set, so ask it for one here.
        //
        // PF-033 rule 4: this is the PRODUCER half of the source-space migration.
        // Moving the consumer alone left the honest count reachable only on the
        // `-n` path and served the output-space fallback silently everywhere else
        // -- the same arithmetic the branch below exists to replace, now hidden
        // behind a flag no caller of the truncation goldens sets.
        //
        // The two producer variants are the same code: `transform_*_with_spans`
        // delegates to `transform_*_with_spans_and_line_map` and drops the map, and
        // no transform reads `line_numbers`, so the TEXT and the spans are
        // byte-identical either way. Only the map's presence changes, and it is
        // dropped again before returning when the caller did not ask for it.
        let map_config = (config.last_lines.is_some() && !config.line_numbers).then(|| {
            let mut with_map = config.clone();
            with_map.line_numbers = true;
            with_map
        });
        let transform_config = map_config.as_ref().unwrap_or(config);

        let (result, line_map) = match crate::transform::transform_tree_with_line_map(
            source,
            &tree,
            self,
            transform_config,
        ) {
            Ok(v) => v,
            // A structural safety cap overflowed — a legitimate but very large
            // file (e.g. a machine-generated weight table) that we cannot
            // compress without exceeding the cap. Rather than failing the
            // command, degrade to a lossless raw passthrough (honoring
            // max_lines/last_lines so a `head`-style request still yields a
            // window, not the whole file). (#317: compress, never truncate;
            // if we can't compress, cleanly passthrough.) The passthrough
            // branch handles its own truncation and returns early, so the
            // last_lines post-processing below is correctly bypassed.
            Err(e) if e.is_complexity_limit() => {
                let (content, _has_errors, line_map) =
                    self.transform_passthrough_with_line_map(source, config)?;
                return Ok((content, false, line_map, true)); // degraded: AST cap hit
            }
            Err(e) => return Err(e),
        };

        // Apply last_lines truncation as a post-processing step (B5: pass elision_hint).
        //
        // E5: the tree-sitter transform restructures the text exactly as the serde
        // transforms do — structure/signatures/types collapse whole bodies — so
        // `result` has far fewer lines than `source`. The marker must state SOURCE
        // lines omitted so agents know the true scope of what they cannot see
        // (ADR-011 class 1). PF-033 rule 1: hand the truncator the source-space
        // count rather than letting it re-derive one from the rendered output,
        // which no longer distinguishes content from marker.
        //
        // PF-033 rule 4 (regression-02): handing it `Some(source.lines().count())`
        // satisfied rule 1 for the TOTAL and then let the truncator finish the sum
        // in the wrong space — `source_total - (retained OUTPUT lines)` — which
        // over-reports "N lines above" by however many source lines the transform
        // collapsed inside the retained window. The marker's claim is POSITIONAL,
        // so it is resolved positionally: the line map already knows which source
        // line the window's first output line came from, and everything above that
        // line is what is above the window.
        let (result, line_map) = if let Some(n) = config.last_lines {
            let source_line_count = source.lines().count();
            let map_for_window = line_map.as_deref();
            let (truncated, _start) =
                crate::transform::truncate::simple_last_line_truncate_with_omitted(
                    &result,
                    self,
                    n,
                    config.elision_hint.as_deref(),
                    |start, output_total| {
                        window_first_source_line(map_for_window, start).map_or_else(
                            || {
                                // No annotated line at or after the window start:
                                // keep the pre-existing arithmetic rather than
                                // fabricate a positional claim. Wrong-but-bounded,
                                // and identical to what shipped.
                                let retained = output_total.saturating_sub(start);
                                source_line_count.saturating_sub(retained)
                            },
                            // 1-indexed source line -> count of lines above it.
                            |first| first.saturating_sub(1),
                        )
                    },
                )?;
            // Reconcile the line map after last_lines truncation -- but only when
            // the caller actually wants a map back. When the map was requested
            // solely to resolve the marker's count above, reconciling it would be
            // work whose only consumer is the drop below.
            let final_map = if config.line_numbers {
                line_map.as_ref().map(|map| {
                    crate::transform::reconcile_line_map_after_truncation(&result, &truncated, map)
                })
            } else {
                None
            };
            (truncated, final_map)
        } else {
            (result, line_map)
        };

        // `source_line_map` is documented as `None` whenever `line_numbers` is
        // false, and the map above may have been requested purely to resolve the
        // tail marker's positional count. Enforce the contract ONCE, here, rather
        // than leaving it to depend on which branch produced the value: the
        // `final_map` gate above is then only an optimisation (skip a reconcile
        // nobody reads), and a future producer that starts asking for a map for
        // some other reason cannot leak one through this return.
        let line_map = line_map.filter(|_| config.line_numbers);

        Ok((result, parse_errors, line_map, false)) // normal tree-sitter transform, not degraded
    }

    /// Passthrough branch of `transform_source_with_line_map`.
    ///
    /// Handles Full mode (all languages) and Minimal/Pseudo mode for serde-based /
    /// Markdown languages where there is nothing structural to strip. The source
    /// is returned verbatim (subject to `max_lines` / `last_lines` truncation).
    ///
    /// Line maps are built arithmetically from source line counts rather than via
    /// content-based matching to avoid duplicate-line mis-attribution (e.g. `}` matching
    /// its first occurrence instead of the tail occurrence). The one input the
    /// arithmetic does not own is where the `--last-lines` window begins: that comes
    /// back from the truncator, which may move it forward (#511).
    fn transform_passthrough_with_line_map(
        self,
        source: &str,
        config: &TransformConfig,
    ) -> Result<(String, bool, Option<Vec<usize>>)> {
        if let Some(n) = config.last_lines {
            // ARCHITECTURE: For passthrough (identity transform), build the source
            // line map directly from arithmetic instead of using
            // reconcile_line_map_after_truncation. Content-based reconciliation uses
            // forward scanning which matches duplicate lines (e.g. `}`) to their
            // FIRST occurrence rather than the correct tail occurrence.
            //
            // simple_last_line_truncate produces:
            //   - If total <= n: unchanged (identity map)
            //   - If total > n: 1 marker line + the tail from `start` (below)
            //
            // Marker line gets source_line = 0 (no annotation).
            // Content line i (0-indexed within content) gets source_line
            // `start + 1 + i` (1-indexed).
            let source_line_count = source.lines().count();
            // E3: source_line_count=None is correct here — `source` IS the original
            // text, so lines.len() == source_line_count. Pass None to avoid recomputing.
            //
            // PF-019 / #511: take the retained start FROM the truncator. This map is
            // the ONLY source of the `-n` annotations, and the window is no longer at
            // a fixed offset: #511 moves it forward when it would otherwise begin
            // inside a multi-line string literal or a Markdown code fence. A start
            // recomputed here would disagree with the truncator's and silently
            // mislabel every retained line.
            let (truncated, start) =
                crate::transform::truncate::simple_last_line_truncate_with_start(
                    source,
                    self,
                    n,
                    config.elision_hint.as_deref(),
                    None,
                )?;
            let line_map = if config.line_numbers {
                if source_line_count <= n {
                    // No truncation occurred: identity map
                    let count = truncated.lines().count();
                    Some((1..=count).collect::<Vec<usize>>())
                } else {
                    // Truncation occurred: 1 marker line + the retained tail.
                    // N-total semantics (b5507ad / ADR-016): `--last-lines N` yields at
                    // most N lines TOTAL, so the marker consumes one of the N slots.
                    // `start` is the truncator's own 0-based first retained line, so
                    // n_content is whatever is left after it — n-1 in the common case,
                    // fewer when #511 moved the window forward.
                    let n_content = source_line_count.saturating_sub(start);
                    let start_line = start + 1; // 1-indexed
                    let mut map = Vec::with_capacity(1 + n_content);
                    map.push(0_usize); // marker line has no annotation
                    for i in 0..n_content {
                        map.push(start_line + i);
                    }
                    Some(map)
                }
            } else {
                None
            };
            return Ok((truncated, false, line_map));
        }

        // Apply max_lines truncation for passthrough paths. Tree-sitter languages
        // handle max_lines inside transform_tree via AST-aware priority selection,
        // but for passthrough (Full mode or serde/Markdown Minimal/Pseudo) we must
        // apply it here as a simple line truncation (B5: pass elision_hint).
        if let Some(max_lines) = config.max_lines {
            // E3: source_line_count=None is correct — `source` IS the original text.
            let truncated = crate::transform::truncate::simple_line_truncate(
                source,
                self,
                max_lines,
                config.elision_hint.as_deref(),
                None,
            )?;
            let line_map = if config.line_numbers {
                // After simple_line_truncate the output is a prefix of the source
                // (with an optional trailing truncation marker). Build the map by
                // matching output lines to source lines in order.
                let map = crate::transform::compute_line_map_by_text_matching(source, &truncated);
                Some(map)
            } else {
                None
            };
            return Ok((truncated, false, line_map));
        }

        let line_map = if config.line_numbers {
            // Full mode (passthrough): identity map
            // For serde-based Minimal/Pseudo passthrough: also identity (source is output)
            let n = source.lines().count();
            Some((1..=n).collect::<Vec<usize>>())
        } else {
            None
        };
        Ok((source.to_string(), false, line_map))
    }

    /// Serde branch of `transform_source_with_line_map`.
    ///
    /// Handles JSON/YAML/TOML in non-Full modes. The serde parsers restructure
    /// the content so there is no per-line source correspondence; this function
    /// always returns `None` for the source line map.
    ///
    /// ARCHITECTURE: We call the serde transforms directly here rather than
    /// re-entering `transform_source` to avoid circular delegation (since
    /// `transform_source` now delegates to `transform_source_with_line_map`).
    fn transform_serde_with_line_map(
        self,
        source: &str,
        config: &TransformConfig,
    ) -> Result<(String, bool, Option<Vec<usize>>)> {
        let (raw_result, has_errors) = match self {
            Self::Json => (crate::transform::json::transform_json(source)?, false),
            Self::Yaml => (crate::transform::yaml::transform_yaml(source)?, false),
            Self::Toml => (crate::transform::toml::transform_toml(source)?, false),
            // SAFETY: callers must only invoke this for is_serde_based() languages.
            _ => unreachable!("transform_serde_with_line_map called for non-serde language"),
        };
        // E5: compute source line count ONCE — serde transforms restructure the text
        // so raw_result has far fewer lines than source (e.g. 29 vs 327 for ci.yml,
        // a 11.3× understatement). The marker must state SOURCE lines omitted so
        // agents know the true scope of what they cannot see (ADR-011 class 1).
        let source_line_count = source.lines().count();

        // Apply max_lines truncation (no meaningful line map for restructured output)
        // (B5: pass elision_hint through; E5: pass source_line_count for honest counts).
        let result = if let Some(max_lines) = config.max_lines {
            crate::transform::truncate::simple_line_truncate(
                &raw_result,
                self,
                max_lines,
                config.elision_hint.as_deref(),
                Some(source_line_count),
            )?
        } else {
            raw_result
        };
        // Apply last_lines truncation (B5: pass elision_hint through; E5: source count).
        let result = if let Some(n) = config.last_lines {
            crate::transform::truncate::simple_last_line_truncate(
                &result,
                self,
                n,
                config.elision_hint.as_deref(),
                Some(source_line_count),
            )?
        } else {
            result
        };
        Ok((result, has_errors, None))
    }
}

// ============================================================================
// Transformation Modes
// ============================================================================

/// Output transformation mode
///
/// ARCHITECTURE: Modes define what to keep/remove from source code.
/// Each mode has different token reduction characteristics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Mode {
    /// Keep structure only - strip all implementation bodies
    ///
    /// Token reduction: ~60-80% — the only measured figure is 60.3%, on the
    /// production TypeScript codebase in `docs/performance.md`. The range is
    /// stated wide enough to contain it. No CI gate defends the range either way:
    /// the only reduction ratio any test asserts is `> 0.30`, on the JSON and
    /// YAML structure-mode fixtures.
    ///
    /// Keeps:
    /// - Function/method signatures
    /// - Class declarations
    /// - Type definitions
    /// - Imports/exports
    ///
    /// Removes:
    /// - Function bodies (replaced with `{...}`)
    /// - Implementation details
    Structure,

    /// Keep only function/method signatures
    ///
    /// Token reduction: ~85-92%
    ///
    /// More aggressive than Structure mode.
    /// Keeps ONLY callable signatures, removes everything else.
    Signatures,

    /// Keep only type definitions
    ///
    /// Token reduction: ~90-95%
    ///
    /// Keeps:
    /// - Type aliases
    /// - Interface declarations
    /// - Enum definitions
    ///
    /// Removes:
    /// - All implementation code
    /// - Function bodies
    /// - Class implementations
    Types,

    /// No transformation - return original source
    ///
    /// Token reduction: 0%
    ///
    /// Useful for testing and comparing with other modes.
    Full,

    /// Minimal cleanup - strip non-doc comments, normalize blank lines;
    /// module header comments preserved in every language (#476)
    ///
    /// Token reduction: 1.7% over all tokens of 2,468 code files, median 0%
    /// (`docs/modes.md`). A file whose only comments are its module header
    /// reduces by 0% (`tests/fixtures/sql/simple.sql` is such a file).
    ///
    /// Keeps:
    /// - All code (function bodies, implementations, variables, imports)
    /// - Doc comments (JSDoc `/** */`, Python docstrings, Rust `///`/`//!`, Go doc, Javadoc)
    /// - Comments inside function bodies
    /// - Shebangs (`#!/usr/bin/env python3`)
    /// - Module header comments (SPDX, `# frozen_string_literal:`, provenance lines) in
    ///   every language (#476) — the leading run of comments at the top of the file
    ///
    /// Removes:
    /// - Regular single-line comments (`//`, `#`) at module/class level
    ///   (except module header comments, preserved in every language — #476)
    /// - Regular block comments (`/* */`) at module/class level
    /// - Trailing whitespace left by comment removal
    /// - Excessive blank lines (3+ consecutive -> 2)
    ///
    /// Passthrough (return source unchanged):
    /// - JSON, YAML, Markdown
    Minimal,

    /// Pseudo mode - strips syntactic noise while preserving logic flow
    ///
    /// Token reduction: 2.0% over all tokens of 2,468 code files, median 0%
    /// (`docs/modes.md`). See the module header of `crate::transform::pseudo` for
    /// why the value differs between languages.
    ///
    /// Produces pseudocode-like output by removing type annotations, visibility
    /// modifiers, decorators, semicolons, and other syntactic noise while keeping
    /// all logic flow (function bodies, control flow, expressions).
    ///
    /// Keeps:
    /// - All logic (function bodies, control flow, expressions)
    /// - Function/method/class names
    /// - String literals and values
    ///
    /// Removes:
    /// - Type annotations and type parameters
    /// - Visibility modifiers (pub, public, private, etc.)
    /// - Decorators and attributes
    /// - Statement-terminating semicolons
    /// - Language-specific noise (lifetimes, where clauses, etc.)
    ///
    /// Passthrough (return source unchanged):
    /// - JSON, YAML, TOML, Markdown
    Pseudo,
}

impl Mode {
    /// Parse mode from string (for CLI/API)
    pub fn parse(s: &str) -> Option<Self> {
        match s.to_lowercase().as_str() {
            "structure" => Some(Self::Structure),
            "signatures" => Some(Self::Signatures),
            "types" => Some(Self::Types),
            "full" => Some(Self::Full),
            "minimal" => Some(Self::Minimal),
            "pseudo" => Some(Self::Pseudo),
            _ => None,
        }
    }

    /// Get mode name for display
    pub fn name(self) -> &'static str {
        match self {
            Self::Structure => "structure",
            Self::Signatures => "signatures",
            Self::Types => "types",
            Self::Full => "full",
            Self::Minimal => "minimal",
            Self::Pseudo => "pseudo",
        }
    }

    /// Returns the aggressiveness ordering for cascade purposes
    ///
    /// Higher values mean more aggressive token reduction. The percentages below
    /// for signatures and types are targets, not measurements
    /// (sources: `docs/modes.md`):
    /// - Full(0): No transformation, 0% reduction
    /// - Minimal(1): Strip non-doc comments (module header comments preserved in every language, #476), 1.7% reduction
    /// - Pseudo(2): Strip syntactic noise, 2.0% reduction
    /// - Structure(3): Strip bodies, ~60-80% reduction (measured 60.3%)
    /// - Signatures(4): Signatures only, ~85-92% reduction
    /// - Types(5): Types only, ~90-95% reduction
    pub fn aggressiveness(self) -> u8 {
        match self {
            Self::Full => 0,
            Self::Minimal => 1,
            Self::Pseudo => 2,
            Self::Structure => 3,
            Self::Signatures => 4,
            Self::Types => 5,
        }
    }

    /// Returns this mode and all more aggressive modes in cascade order
    ///
    /// Used by the token budget cascade: try each mode from least to most
    /// aggressive until the output fits within the token budget.
    ///
    /// Returns a static slice to avoid heap allocation on every call.
    ///
    /// # Examples
    /// ```
    /// use rskim_core::Mode;
    ///
    /// let cascade = Mode::Structure.cascade_from_here();
    /// assert_eq!(cascade, &[Mode::Structure, Mode::Signatures, Mode::Types]);
    ///
    /// let cascade = Mode::Full.cascade_from_here();
    /// assert_eq!(cascade, &[Mode::Full, Mode::Minimal, Mode::Pseudo, Mode::Structure, Mode::Signatures, Mode::Types]);
    /// ```
    pub fn cascade_from_here(self) -> &'static [Self] {
        match self {
            Self::Full => &[
                Self::Full,
                Self::Minimal,
                Self::Pseudo,
                Self::Structure,
                Self::Signatures,
                Self::Types,
            ],
            Self::Minimal => &[
                Self::Minimal,
                Self::Pseudo,
                Self::Structure,
                Self::Signatures,
                Self::Types,
            ],
            Self::Pseudo => &[Self::Pseudo, Self::Structure, Self::Signatures, Self::Types],
            Self::Structure => &[Self::Structure, Self::Signatures, Self::Types],
            Self::Signatures => &[Self::Signatures, Self::Types],
            Self::Types => &[Self::Types],
        }
    }
}

// ============================================================================
// Configuration
// ============================================================================

/// Configuration for transformation
///
/// ARCHITECTURE: This is injected into transform functions (no global state).
///
/// This struct is `#[non_exhaustive]` — new fields may be added in minor releases.
/// Construct via [`TransformConfig::with_mode`] and the `with_*` builder methods
/// rather than a struct literal, so future fields do not break your code.
#[non_exhaustive]
#[derive(Debug, Clone)]
pub struct TransformConfig {
    /// Transformation mode
    pub mode: Mode,

    /// Whether to preserve structural comments
    ///
    /// If true, keeps comments that describe structure (e.g., JSDoc, docstrings).
    /// If false, strips all comments.
    pub preserve_comments: bool,

    /// Whether to use caching
    ///
    /// NOTE: This field is reserved for future library users who want to implement
    /// their own caching. The CLI (rskim binary) implements caching separately
    /// and ignores this field. See: crates/rskim/src/cache.rs
    pub cache_enabled: bool,

    /// Maximum output lines (AST-aware truncation)
    ///
    /// When set, truncates output to at most N lines using priority-based
    /// selection that preserves AST node boundaries. Types and signatures
    /// are kept over imports, which are kept over function bodies.
    /// Omission markers are inserted between gaps.
    ///
    /// When None, no truncation is applied (full output).
    pub max_lines: Option<usize>,

    /// Last N lines truncation
    ///
    /// When set, keeps only the last N lines of output, prepending a
    /// language-appropriate truncation marker. Mutually exclusive with
    /// `max_lines` (enforced at CLI level).
    ///
    /// When None, no last-lines truncation is applied.
    pub last_lines: Option<usize>,

    /// Annotate output with source line numbers.
    ///
    /// ARCHITECTURE: Line number formatting is applied at the CLI layer (rskim binary),
    /// not in the core library. This field is part of `TransformConfig` so it can be
    /// included in the public API for `transform_with_line_map()`, but the core library
    /// does NOT apply formatting — it only computes and returns the source line map.
    ///
    /// When `true`, `transform_with_line_map()` returns a `Some(Vec<usize>)` source line
    /// map alongside the transformed text. The CLI applies `{line}\t{content}` formatting.
    ///
    /// When `false` (default), the source line map is `None` and no line number
    /// computation is performed.
    pub line_numbers: bool,

    /// Remedy hint appended to truncation/elision markers (B5 / ADR-011).
    ///
    /// When set, the core library appends this string to every elision marker it
    /// emits (e.g. `"… (N lines truncated) — SKIM_PASSTHROUGH=1 for full output"`).
    ///
    /// ARCHITECTURE: Defaults to `None` so the library stays CLI-agnostic.
    /// The CLI layer (rskim binary) sets it to `"SKIM_PASSTHROUGH=1 for full output"`
    /// via `with_elision_hint` in `cascade::build_config_with_opts`. Library users
    /// who do not populate this field get markers without the remedy clause.
    pub elision_hint: Option<String>,
}

impl Default for TransformConfig {
    fn default() -> Self {
        Self {
            mode: Mode::Structure,
            preserve_comments: true,
            cache_enabled: false,
            max_lines: None,
            last_lines: None,
            line_numbers: false,
            elision_hint: None,
        }
    }
}

impl TransformConfig {
    /// Create config with specific mode
    pub fn with_mode(mode: Mode) -> Self {
        Self {
            mode,
            ..Default::default()
        }
    }

    /// Builder: Set comment preservation
    pub fn preserve_comments(mut self, preserve: bool) -> Self {
        self.preserve_comments = preserve;
        self
    }

    /// Builder: Enable caching
    pub fn with_cache(mut self, enabled: bool) -> Self {
        self.cache_enabled = enabled;
        self
    }

    /// Builder: Set maximum output lines (AST-aware truncation)
    ///
    /// When set, output is truncated to at most `n` lines using priority-based
    /// selection that preserves AST node boundaries.
    pub fn with_max_lines(mut self, n: usize) -> Self {
        self.max_lines = Some(n);
        self
    }

    /// Builder: Set last-N-lines truncation
    ///
    /// When set, keeps only the last `n` lines of output, prepending a
    /// language-appropriate truncation marker.
    pub fn with_last_lines(mut self, n: usize) -> Self {
        self.last_lines = Some(n);
        self
    }

    /// Builder: Enable source line number annotation.
    ///
    /// When enabled, `transform_with_line_map()` returns a source line map
    /// alongside the transformed text. The CLI applies `{line}\t{content}`
    /// formatting.
    pub fn with_line_numbers(mut self, enabled: bool) -> Self {
        self.line_numbers = enabled;
        self
    }

    /// Builder: Set the remedy hint appended to elision markers (B5 / ADR-011).
    ///
    /// Called by the CLI layer (rskim binary) to thread `"SKIM_PASSTHROUGH=1
    /// for full output"` into every truncation/elision marker the core library
    /// emits. Library users who do not call this get markers without the clause.
    pub fn with_elision_hint(mut self, hint: impl Into<String>) -> Self {
        self.elision_hint = Some(hint.into());
        self
    }
}

// ============================================================================
// Output Types
// ============================================================================

/// Result of transformation with optional metadata
///
/// ARCHITECTURE: Separate struct for future extensibility (token counts, timing, etc.)
#[derive(Debug, Clone)]
pub struct TransformResult {
    /// Transformed source code
    pub content: String,

    /// Original token count (optional, Phase 3)
    pub original_tokens: Option<usize>,

    /// Transformed token count (optional, Phase 3)
    pub transformed_tokens: Option<usize>,

    /// Time taken to transform in milliseconds (optional, for debugging)
    pub duration_ms: Option<u64>,
}

impl TransformResult {
    /// Create result with just content
    pub fn new(content: String) -> Self {
        Self {
            content,
            original_tokens: None,
            transformed_tokens: None,
            duration_ms: None,
        }
    }

    /// Get token reduction percentage (if counts available)
    pub fn reduction_percentage(&self) -> Option<f32> {
        match (self.original_tokens, self.transformed_tokens) {
            (Some(orig), Some(trans)) if orig > 0 => {
                Some(((orig - trans) as f32 / orig as f32) * 100.0)
            }
            _ => None,
        }
    }
}

// ============================================================================
// Error Types
// ============================================================================

/// Error types for Skim operations
///
/// ARCHITECTURE: Using thiserror for ergonomic error handling.
/// All library functions return Result<T, SkimError>.
/// NO panics allowed in library code (enforced by clippy lints).
///
/// This enum is `#[non_exhaustive]` — new variants may be added in minor versions
/// without a semver-breaking change (matches sibling crates rskim-tokens, rskim-llm
/// and rskim-contract).
#[non_exhaustive]
#[derive(Debug, Error)]
pub enum SkimError {
    /// Language could not be detected from file path
    #[error("Unsupported language for file: {0}")]
    UnsupportedLanguage(PathBuf),

    /// tree-sitter failed to parse source code
    #[error("Failed to parse source code: {0}")]
    ParseError(String),

    /// The input is too large or too deeply nested to compress.
    /// The transform returns raw text instead. For Markdown nesting, `count`
    /// is an estimate of 200 or more, not the actual depth.
    /// Depth limits for JSON, YAML and TOML still return [`SkimError::ParseError`].
    #[error("{what} exceeded safety cap: {count} (max: {max})")]
    ComplexityLimit {
        what: &'static str,
        count: usize,
        max: usize,
    },

    /// tree-sitter language loading error
    #[error("Tree-sitter language error: {0}")]
    TreeSitterError(#[from] tree_sitter::LanguageError),

    /// File I/O error (NOTE: Should only occur in CLI, not core)
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),

    /// Invalid configuration
    #[error("Invalid configuration: {0}")]
    ConfigError(String),

    /// Cache error (reserved for future use)
    ///
    /// NOTE: The CLI implements its own caching layer and doesn't use this error.
    #[error("Cache error: {0}")]
    CacheError(String),

    /// UTF-8 conversion error
    #[error("UTF-8 error: {0}")]
    Utf8Error(#[from] std::str::Utf8Error),
}

impl SkimError {
    /// Returns `true` for [`SkimError::ComplexityLimit`].
    /// The input is too big or too deeply nested to compress, so the transform returns raw text.
    /// Callers can use this check to tell a limit from a parse failure.
    #[must_use]
    pub fn is_complexity_limit(&self) -> bool {
        matches!(self, SkimError::ComplexityLimit { .. })
    }
}

/// Result type alias for Skim operations
///
/// ARCHITECTURE: Use this instead of std::result::Result throughout the library.
pub type Result<T> = std::result::Result<T, SkimError>;

// ============================================================================
// Cache Types (Reserved for Future Library Users)
// ============================================================================
//
// NOTE: The CLI (rskim binary) has its own caching implementation.
// See: crates/rskim/src/cache.rs
//
// These types are kept here for documentation and potential future use by
// library consumers who want to implement their own caching strategies.
// The core library itself remains pure and I/O-free.

// ============================================================================
// Parser Types
// ============================================================================

/// The extension of `path` that picks a grammar: empty when the path has no
/// extension or when the extension is not UTF-8.
///
/// This is the one place that reads a grammar extension off a path. Both
/// [`Parser::new_for_path`] and [`crate::transform_with_line_map_for_path`]
/// use it, so a symbol read and a transform of one file pick the same grammar.
pub(crate) fn grammar_extension(path: &Path) -> &str {
    path.extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
}

/// Start of the tree-sitter log line for the start of error recovery. Another
/// tree-sitter version can change it; a test of the stop then fails.
const ERROR_RECOVERY_LOG: &str = "resume version";

/// [`Parser::parse_clean`] watches the log for `WATCHED_CHECKS` progress checks
/// after each `PLAIN_CHECKS` without it. One check is 100 parse steps. The log
/// makes a parse much slower, so it is on for a small part only. An error that
/// makes a parse slow comes back many times, so a short look finds it.
const PLAIN_CHECKS: usize = 32;
const WATCHED_CHECKS: usize = 1;

/// Wrapper around tree-sitter Parser with language context
///
/// ARCHITECTURE: Parser is injected, not global.
/// Each Parser instance is bound to a specific language.
pub struct Parser {
    language: Language,
    tree_sitter_parser: tree_sitter::Parser,
    /// Parses that stopped early. A stop and a full parse with an error give
    /// the same result to a caller, so a test counts the stops.
    #[cfg(test)]
    pub(crate) stopped_parses: usize,
}

impl Parser {
    /// Create parser for specific language
    ///
    /// # Errors
    /// Returns `SkimError::TreeSitterError` if grammar fails to load.
    /// Returns `SkimError::ConfigError` for languages that don't use tree-sitter (e.g., JSON).
    pub fn new(language: Language) -> Result<Self> {
        let ts_language = language.to_tree_sitter().ok_or_else(|| {
            SkimError::ConfigError(format!(
                "{} does not use tree-sitter parser",
                language.name()
            ))
        })?;

        Self::with_grammar(language, &ts_language)
    }

    /// Create parser for a language and the extension of the file it will read.
    ///
    /// The extension picks the grammar where one language needs two: `tsx`
    /// selects the TSX grammar for [`Language::TypeScript`], because the plain
    /// TypeScript grammar reads JSX as a type assertion and loses every
    /// declaration after it. Every other pair behaves like [`Parser::new`].
    ///
    /// [`Language::from_extension`] does not change: `.tsx` stays
    /// [`Language::TypeScript`]. The transform modes give a file path, and
    /// [`crate::transform_with_line_map_for_path`] passes its extension here, so
    /// they parse a `.tsx` file with the TSX grammar too.
    ///
    /// # Errors
    /// Same as [`Parser::new`].
    pub fn new_for_extension(language: Language, ext: &str) -> Result<Self> {
        if language == Language::TypeScript && ext.eq_ignore_ascii_case("tsx") {
            return Self::with_grammar(language, &tree_sitter_typescript::LANGUAGE_TSX.into());
        }
        Self::new(language)
    }

    /// Create parser for a language and the path of the file it will read.
    ///
    /// The path only gives the extension for [`Parser::new_for_extension`]. It
    /// is never read, and it never changes `language`. A path with no
    /// extension, or with an extension that is not UTF-8, gives the grammar of
    /// [`Parser::new`].
    ///
    /// # Errors
    /// Same as [`Parser::new`].
    pub fn new_for_path(language: Language, path: &Path) -> Result<Self> {
        Self::new_for_extension(language, grammar_extension(path))
    }

    /// Pair every Markdown block grammar with [`Language::Markdown`].
    /// The language value, not the grammar, enables the Markdown limit check.
    fn with_grammar(language: Language, grammar: &tree_sitter::Language) -> Result<Self> {
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(grammar)?;

        Ok(Self {
            language,
            tree_sitter_parser: parser,
            #[cfg(test)]
            stopped_parses: 0,
        })
    }

    fn check_limits(&self, source: &str) -> Result<()> {
        crate::parser::grammar_limits::check_grammar_limits(self.language, source)
    }

    /// Parse source code into AST
    ///
    /// ARCHITECTURE: Returns tree-sitter Tree, not custom AST.
    /// Transformation layer operates directly on tree-sitter nodes.
    ///
    /// # Errors
    /// Returns `SkimError::ParseError` if parsing fails.
    /// Returns `SkimError::ComplexityLimit` at the Markdown nesting limit.
    pub fn parse(&mut self, source: &str) -> Result<tree_sitter::Tree> {
        self.parse_from(source, None)
    }

    /// As [`Parser::parse`], and take the unchanged parts from `old_tree`, the
    /// tree of an earlier text. The caller must first give each change between
    /// the two texts to `old_tree` with `Tree::edit`.
    pub(crate) fn parse_from(
        &mut self,
        source: &str,
        old_tree: Option<&tree_sitter::Tree>,
    ) -> Result<tree_sitter::Tree> {
        self.check_limits(source)?;
        self.tree_sitter_parser
            .parse(source, old_tree)
            .ok_or_else(|| {
                SkimError::ParseError(format!("Failed to parse {} source", self.language.name()))
            })
    }

    /// Parse source code into AST, stopping once `limit` has passed.
    ///
    /// Returns `Ok(None)` when the time bound stopped the parse. The caller
    /// then has no tree for this source and must treat the file as unlabelled.
    /// A stopped parse resets the parser, so the next parse starts from the
    /// beginning of its own source and never resumes this one.
    ///
    /// The parser reads the clock about once per 100 parse steps, so a source
    /// short enough to finish before the first read always parses, whatever the
    /// limit. The clock starts after the input limit check.
    ///
    /// # Errors
    /// Returns `SkimError::ParseError` if parsing fails for a reason other than
    /// the time bound.
    /// Returns `SkimError::ComplexityLimit` at the Markdown nesting limit.
    pub fn parse_bounded(
        &mut self,
        source: &str,
        limit: Duration,
    ) -> Result<Option<tree_sitter::Tree>> {
        self.check_limits(source)?;
        let start = Instant::now();
        let mut stopped = false;
        // The callback returns true to stop the parse (tree-sitter 0.25
        // `ParseOptions::progress_callback`; the C API cancels the parse when
        // the callback returns true).
        let stop_when_past_limit = |_: &tree_sitter::ParseState| {
            stopped = start.elapsed() >= limit;
            stopped
        };
        let tree = self.parse_until(source, stop_when_past_limit);

        if tree.is_none() && !stopped {
            return Err(SkimError::ParseError(format!(
                "Failed to parse {} source",
                self.language.name()
            )));
        }
        Ok(tree)
    }

    /// Parse `source`, and stop soon after a syntax error. A stop needs no
    /// clock, so the same source always gives the same answer. `None`: no full
    /// tree. A tree can still hold an error, for example one near its end.
    ///
    /// A source with no error is never stopped. Its parse pauses to set or
    /// remove the log, and goes on from there.
    pub(crate) fn parse_clean(&mut self, source: &str) -> Option<tree_sitter::Tree> {
        self.check_limits(source).ok()?;
        let error = Rc::new(Cell::new(false));
        let mut tree = None;
        // Each part does at least 100 parse steps, so a clean parse needs far
        // fewer parts than the source has bytes.
        for part in 0..source.len().saturating_add(2) {
            let watched = part % 2 == 1;
            let mut left = if watched {
                // `ParseState::has_error` stays false while one of several
                // readings of the text has no error, and that can be all of a
                // long parse. The log line comes when no reading is left
                // without one.
                let seen = Rc::clone(&error);
                self.tree_sitter_parser
                    .set_logger(Some(Box::new(move |_, message| {
                        if message.starts_with(ERROR_RECOVERY_LOG) {
                            seen.set(true);
                        }
                    })));
                WATCHED_CHECKS
            } else {
                PLAIN_CHECKS
            };
            tree = self.parse_part(source, |state| {
                if state.has_error() {
                    error.set(true);
                }
                left = left.saturating_sub(1);
                error.get() || left == 0
            });
            self.tree_sitter_parser.set_logger(None);
            // With checks left, the parse did not pause: it ended.
            if tree.is_some() || error.get() || left > 0 {
                break;
            }
        }
        if tree.is_none() {
            self.drop_stopped_parse();
        }
        tree
    }

    /// Parse `source` until `stop` returns true. The parser calls it about once
    /// per 100 parse steps.
    fn parse_until(
        &mut self,
        source: &str,
        stop: impl FnMut(&tree_sitter::ParseState) -> bool,
    ) -> Option<tree_sitter::Tree> {
        let tree = self.parse_part(source, stop);
        if tree.is_none() {
            self.drop_stopped_parse();
        }
        tree
    }

    /// As [`Parser::parse_until`], but the next call goes on from the stop. The
    /// caller must pass the same `source` again or call
    /// [`Parser::drop_stopped_parse`].
    fn parse_part(
        &mut self,
        source: &str,
        mut stop: impl FnMut(&tree_sitter::ParseState) -> bool,
    ) -> Option<tree_sitter::Tree> {
        let options = tree_sitter::ParseOptions::new().progress_callback(&mut stop);
        let bytes = source.as_bytes();
        self.tree_sitter_parser.parse_with_options(
            &mut |offset, _| bytes.get(offset..).unwrap_or_default(),
            None,
            Some(options),
        )
    }

    /// A parse that stopped early would otherwise resume at its stop point on
    /// the next call, whatever source that call passes.
    fn drop_stopped_parse(&mut self) {
        #[cfg(test)]
        {
            self.stopped_parses += 1;
        }
        self.tree_sitter_parser.reset();
    }

    /// Get language for this parser
    pub fn language(&self) -> Language {
        self.language
    }

    /// Transform source reusing this parser (avoids parser re-creation).
    ///
    /// Only works for tree-sitter languages. For non-tree-sitter languages
    /// (JSON, YAML, TOML), use [`transform_with_config`](crate::transform_with_config) directly.
    ///
    /// # Errors
    /// Returns `SkimError::ParseError` if parsing fails, or
    /// `SkimError::ComplexityLimit` if a structural safety cap is exceeded.
    pub fn transform(&mut self, source: &str, config: &TransformConfig) -> Result<String> {
        let tree = self.parse(source)?;
        crate::transform::transform_tree(source, &tree, self.language, config)
    }
}

// ============================================================================
// Type Tests
// ============================================================================

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // Unwrapping/expect is acceptable in tests
mod tests {
    use super::*;

    #[test]
    fn test_language_from_extension() {
        assert_eq!(Language::from_extension("ts"), Some(Language::TypeScript));
        assert_eq!(Language::from_extension("tsx"), Some(Language::TypeScript));
        assert_eq!(Language::from_extension("py"), Some(Language::Python));
        assert_eq!(Language::from_extension("unknown"), None);
    }

    #[test]
    fn test_language_from_path() {
        assert_eq!(
            Language::from_path(Path::new("src/main.rs")),
            Some(Language::Rust)
        );
        assert_eq!(
            Language::from_path(Path::new("test.py")),
            Some(Language::Python)
        );
        assert_eq!(Language::from_path(Path::new("no_extension")), None);
    }

    #[test]
    fn test_mode_parse() {
        assert_eq!(Mode::parse("structure"), Some(Mode::Structure));
        assert_eq!(Mode::parse("STRUCTURE"), Some(Mode::Structure));
        assert_eq!(Mode::parse("pseudo"), Some(Mode::Pseudo));
        assert_eq!(Mode::parse("PSEUDO"), Some(Mode::Pseudo));
        assert_eq!(Mode::parse("invalid"), None);
    }

    #[test]
    fn test_transform_config_builder() {
        let config = TransformConfig::with_mode(Mode::Signatures)
            .preserve_comments(false)
            .with_cache(true);

        assert_eq!(config.mode, Mode::Signatures);
        assert!(!config.preserve_comments);
        assert!(config.cache_enabled);
        assert_eq!(config.max_lines, None);
    }

    #[test]
    fn test_transform_config_with_max_lines() {
        let config = TransformConfig::with_mode(Mode::Structure).with_max_lines(50);

        assert_eq!(config.mode, Mode::Structure);
        assert_eq!(config.max_lines, Some(50));
    }

    /// A file that overflows the AST node cap must NOT fail the command: the
    /// dispatcher degrades to a lossless raw passthrough. (#317 — graceful
    /// degradation for legitimately large generated files like weight tables.)
    fn over_cap_python_source() -> String {
        // ~25 AST nodes/line × 4500 lines > MAX_AST_NODES (100,000). Mirrors the
        // generator in transform::minimal's cap test.
        let mut source = String::new();
        for _ in 0..4500 {
            source.push_str("x = ");
            for j in 0..20 {
                if j > 0 {
                    source.push_str(" + ");
                }
                source.push_str(&j.to_string());
            }
            source.push('\n');
        }
        source
    }

    #[test]
    fn over_cap_file_degrades_to_passthrough_not_error() {
        let source = over_cap_python_source();
        // Minimal and Pseudo count EVERY AST node, so this bodyless source
        // overflows the node cap in both — the reported scenario. Both must degrade rather than erroring.
        // (Structure/Signatures/Types count body-replacements/signatures/type-
        // defs and reach the SAME dispatcher degrade-point on overflow; they are
        // not exercised here because triggering their caps needs a far larger,
        // much slower fixture.)
        for mode in [Mode::Minimal, Mode::Pseudo] {
            let config = TransformConfig::with_mode(mode);
            let result = Language::Python.transform_source_with_line_map(&source, &config);
            assert!(
                result.is_ok(),
                "{mode:?} must degrade to passthrough, got error: {:?}",
                result.as_ref().err()
            );
            let (output, _has_errors, _map, degraded) = result.unwrap();
            assert!(degraded, "{mode:?} degradation must set degraded=true");
            // Passthrough is lossless: the raw source is returned verbatim.
            assert_eq!(
                output, source,
                "{mode:?} degradation must return the raw source verbatim"
            );
        }
    }

    #[test]
    fn over_cap_file_with_max_lines_yields_a_window_not_whole_file() {
        // `skim file --mode=pseudo --max-lines N`
        // must still yield a small window when the file overflows the cap —
        // never the entire 4500-line file.
        let source = over_cap_python_source();
        let config = TransformConfig::with_mode(Mode::Pseudo).with_max_lines(40);
        let (output, _has_errors, _map, _degraded) = Language::Python
            .transform_source_with_line_map(&source, &config)
            .expect("over-cap file with max_lines must degrade, not error");
        assert!(
            output.lines().count() <= 41,
            "max_lines=40 passthrough must window the file (got {} lines)",
            output.lines().count()
        );
    }

    #[test]
    fn test_transform_config_with_last_lines() {
        let config = TransformConfig::with_mode(Mode::Structure).with_last_lines(10);

        assert_eq!(config.mode, Mode::Structure);
        assert_eq!(config.last_lines, Some(10));
        assert_eq!(config.max_lines, None);
    }

    #[test]
    fn test_transform_result_reduction() {
        let mut result = TransformResult::new("transformed".to_string());
        result.original_tokens = Some(1000);
        result.transformed_tokens = Some(200);

        assert_eq!(result.reduction_percentage(), Some(80.0));
    }

    // ========================================================================
    // Mode ordering and cascade tests
    // ========================================================================

    #[test]
    fn test_mode_aggressiveness_ordering() {
        assert_eq!(Mode::Full.aggressiveness(), 0);
        assert_eq!(Mode::Minimal.aggressiveness(), 1);
        assert_eq!(Mode::Pseudo.aggressiveness(), 2);
        assert_eq!(Mode::Structure.aggressiveness(), 3);
        assert_eq!(Mode::Signatures.aggressiveness(), 4);
        assert_eq!(Mode::Types.aggressiveness(), 5);
    }

    #[test]
    fn test_mode_aggressiveness_monotonic() {
        // Each subsequent mode is strictly more aggressive
        let modes = [
            Mode::Full,
            Mode::Minimal,
            Mode::Pseudo,
            Mode::Structure,
            Mode::Signatures,
            Mode::Types,
        ];
        for window in modes.windows(2) {
            assert!(
                window[0].aggressiveness() < window[1].aggressiveness(),
                "{:?} should be less aggressive than {:?}",
                window[0],
                window[1]
            );
        }
    }

    #[test]
    fn test_cascade_from_full() {
        let cascade = Mode::Full.cascade_from_here();
        assert_eq!(
            cascade,
            vec![
                Mode::Full,
                Mode::Minimal,
                Mode::Pseudo,
                Mode::Structure,
                Mode::Signatures,
                Mode::Types
            ]
        );
    }

    #[test]
    fn test_cascade_from_structure() {
        let cascade = Mode::Structure.cascade_from_here();
        assert_eq!(
            cascade,
            vec![Mode::Structure, Mode::Signatures, Mode::Types]
        );
    }

    #[test]
    fn test_cascade_from_signatures() {
        let cascade = Mode::Signatures.cascade_from_here();
        assert_eq!(cascade, vec![Mode::Signatures, Mode::Types]);
    }

    #[test]
    fn test_cascade_from_types() {
        let cascade = Mode::Types.cascade_from_here();
        assert_eq!(cascade, vec![Mode::Types]);
    }

    #[test]
    fn test_cascade_from_minimal() {
        let cascade = Mode::Minimal.cascade_from_here();
        assert_eq!(
            cascade,
            vec![
                Mode::Minimal,
                Mode::Pseudo,
                Mode::Structure,
                Mode::Signatures,
                Mode::Types
            ]
        );
    }

    #[test]
    fn test_cascade_from_pseudo() {
        let cascade = Mode::Pseudo.cascade_from_here();
        assert_eq!(
            cascade,
            vec![Mode::Pseudo, Mode::Structure, Mode::Signatures, Mode::Types]
        );
    }

    #[test]
    fn test_cascade_always_includes_self() {
        let all_modes = [
            Mode::Full,
            Mode::Minimal,
            Mode::Pseudo,
            Mode::Structure,
            Mode::Signatures,
            Mode::Types,
        ];
        for mode in &all_modes {
            let cascade = mode.cascade_from_here();
            assert_eq!(
                cascade[0], *mode,
                "Cascade from {:?} should start with itself",
                mode
            );
        }
    }

    #[test]
    fn test_parser_transform_reuse() {
        let mut parser = Parser::new(Language::Rust).unwrap();
        let source = "fn hello() {\n    println!(\"hi\");\n}\n";
        let config = TransformConfig::with_mode(Mode::Structure);
        let result = parser.transform(source, &config).unwrap();
        assert!(result.contains("fn hello()"));
        // Second call reuses the same parser instance
        let result2 = parser.transform(source, &config).unwrap();
        assert_eq!(result, result2);
    }

    // ========================================================================
    // A5: ComplexityLimit discriminator tests (guard against widening the degrade path)
    // ========================================================================

    #[test]
    fn complexity_limit_is_complexity_limit_returns_true() {
        assert!(
            SkimError::ComplexityLimit {
                what: "AST nodes",
                count: 100_001,
                max: 100_000,
            }
            .is_complexity_limit(),
            "ComplexityLimit variant must return true from is_complexity_limit()"
        );
    }

    #[test]
    fn parse_error_is_complexity_limit_returns_false() {
        assert!(
            !SkimError::ParseError("x".into()).is_complexity_limit(),
            "ParseError must NOT return true from is_complexity_limit() — \
             depth-cap ParseErrors must never be swallowed into the degrade path"
        );
    }

    // ========================================================================
    // A3(c): Serde key-count cap degrades to passthrough, not Err
    // ========================================================================

    /// A JSON document exceeding MAX_JSON_KEYS (10,000) must degrade to lossless
    /// raw passthrough through the serde dispatch path in `transform_source_with_line_map`,
    /// not fail the command. (applies ADR-001 net-savings guard; adheres to #317
    /// compress-never-truncate by falling back cleanly to raw output.)
    #[test]
    fn serde_key_count_exceeded_degrades_to_passthrough_not_error() {
        // Build a JSON object with 10,001 keys, exceeding MAX_JSON_KEYS.
        let mut json = String::from("{");
        for i in 0..10_001_usize {
            if i > 0 {
                json.push(',');
            }
            json.push_str(&format!("\"k{}\": {}", i, i));
        }
        json.push('}');

        // Structure mode routes JSON through transform_serde_with_line_map,
        // where the ComplexityLimit is caught and degraded to passthrough.
        let config = TransformConfig::with_mode(Mode::Structure);
        let result = Language::Json.transform_source_with_line_map(&json, &config);
        assert!(
            result.is_ok(),
            "JSON exceeding MAX_JSON_KEYS must degrade to Ok passthrough, got error: {:?}",
            result.as_ref().err()
        );
        let (output, _has_errors, _map, degraded) = result.unwrap();
        assert!(degraded, "oversized JSON degrade must set degraded=true");
        assert_eq!(
            output, json,
            "degraded serde path must return raw source verbatim"
        );
    }

    #[test]
    fn test_cascade_always_ends_with_types() {
        let all_modes = [
            Mode::Full,
            Mode::Minimal,
            Mode::Pseudo,
            Mode::Structure,
            Mode::Signatures,
            Mode::Types,
        ];
        for mode in &all_modes {
            let cascade = mode.cascade_from_here();
            assert_eq!(
                *cascade.last().unwrap_or(&Mode::Full),
                Mode::Types,
                "Cascade from {:?} should end with Types (most aggressive)",
                mode
            );
        }
    }
}
