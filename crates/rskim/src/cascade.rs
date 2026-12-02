//! Token-budget cascade logic.
//!
//! Progressively applies more aggressive transformation modes until the output
//! fits within a caller-specified token budget, with a final line-truncation
//! fallback.

use std::io::Write as _;

use rskim_core::{
    ElidedSide, KeptDeclarations, Language, Mode, TransformConfig, elision_marker_line,
    truncate_to_token_budget,
};

use crate::output::ELISION_HINT;
use crate::process::{has_lone_cr, line_segments, raw_line_cut};
use crate::tokens;

/// Groups the optional truncation parameters that frequently travel
/// together through cascade and cache functions.  Prevents accidental
/// transposition of same-typed `Option<usize>` positional parameters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct TruncationOptions {
    /// Maximum output lines (AST-aware truncation).
    pub(crate) max_lines: Option<usize>,
    /// Last N lines truncation (mutually exclusive with `max_lines`).
    pub(crate) last_lines: Option<usize>,
    /// Token budget for cascade mode.
    pub(crate) token_budget: Option<usize>,
    /// Strict character limit for a default single-input view, including its notice.
    pub(crate) char_budget: Option<usize>,
}

/// Error message when no transformation mode produces output.
const NO_OUTPUT_MSG: &str = "Token budget cascade: no transformation mode produced output. \
    Ensure the file is in a supported language or specify --language.";

/// Returns `true` when `output` carries a compact elision marker (the bare
/// `… (N lines truncated)` form, including #511 literal-aware variants) *without*
/// the remedy `hint` appended to it.
///
/// When the token budget is too tight to include the hint inline on stdout,
/// `truncate_to_token_budget` drops it and emits only the line count.  The
/// caller must then emit the hint on stderr (ADR-016 channel split;
/// ADR-011 class 1 — unconditional).
///
/// | scenario                        | return  |
/// |--------------------------------|---------|
/// | bare marker — hint absent      | `true`  |
/// | full marker — hint appended    | `false` |
/// | no marker at all               | `false` |
/// | empty string                   | `false` |
///
/// ## Scoping to the last line
///
/// The scan is intentionally restricted to the **last line** of `output` for
/// two independent reasons:
///
/// 1. **Marker vocabulary coverage:** #511 extended the marker to literal-aware
///    forms (`… (N lines truncated; cut inside a string literal)`, `…; cut inside
///    a code fence)`).  These contain `"truncated;"` rather than `"truncated)"`,
///    so the previous whole-buffer regex missed them entirely and the stderr remedy
///    was never emitted.  A scan for `"lines truncated"` (without the closing
///    character) covers all present and future closing characters at once.
///
/// 2. **False-negative prevention:** scanning the whole buffer for the `hint`
///    string matches files that contain the literal text `SKIM_PASSTHROUGH=1 for
///    full output` (e.g. `CLAUDE.md`, `process.rs`, `truncate.rs`) and falsely
///    suppresses the stderr remedy even when the on-stdout marker is genuinely
///    compact.  The marker is always the last line of a truncated output, so
///    scoping to the last line eliminates this false negative.
///
/// **Contract:** do not change the marker wording without updating this function —
/// the scan is deliberately specific to catch vocabulary drift early.
pub(crate) fn compact_marker_without_hint(output: &str, hint: &str) -> bool {
    // Scope to the last line only (see doc above for the two-reason rationale).
    let last_line = output.lines().last().unwrap_or("");
    // "lines truncated" matches the plural standard form ("lines truncated)") and
    // the #511 literal-aware form ("lines truncated; cut inside …").
    // "line truncated" (no 's') matches the singular form.
    let has_marker = last_line.contains("lines truncated") || last_line.contains("line truncated");
    let has_hint = !hint.is_empty() && last_line.contains(hint);
    has_marker && !has_hint
}

/// Build a `TransformConfig` from mode, truncation options, and line number flag.
///
/// The `line_numbers` parameter controls whether the config requests a source line
/// map from `transform_with_line_map`. When building configs for token-budget cascade
/// mode selection, `line_numbers` should be `false` (line numbers are applied after
/// mode selection is complete).
pub(crate) fn build_config(mode: Mode, trunc: &TruncationOptions) -> TransformConfig {
    build_config_with_opts(mode, trunc, false)
}

/// Build a `TransformConfig` with explicit line_numbers flag.
///
/// B5 / ADR-011: always wires `elision_hint` so that every truncation/elision
/// marker produced by rskim-core carries the `SKIM_PASSTHROUGH=1 for full
/// output` remedy clause when the CLI calls this builder.
pub(crate) fn build_config_with_opts(
    mode: Mode,
    trunc: &TruncationOptions,
    line_numbers: bool,
) -> TransformConfig {
    let mut config = TransformConfig::with_mode(mode)
        .with_line_numbers(line_numbers)
        .with_elision_hint(ELISION_HINT);
    if let Some(n) = trunc.max_lines {
        config = config.with_max_lines(n);
    }
    if let Some(n) = trunc.last_lines {
        config = config.with_last_lines(n);
    }
    config
}

/// Count tokens, returning `usize::MAX` on failure (treats errors as over-budget).
fn count_tokens_or_max(text: &str) -> usize {
    tokens::count_tokens(text).unwrap_or_else(|e| {
        eprintln!("[skim] warning: token counting failed, treating as over-budget: {e}");
        usize::MAX
    })
}

/// Count `text` as the reader gets it. A guarded view that is not empty gains
/// one final newline (`process::terminate_view`, #661). The fit checks count
/// that newline too, so a `--tokens N` bound holds for the bytes served
/// (ADR-016). For a view that the guard does not see, the count is one token
/// too high at most, which only makes the bound stricter.
fn count_served_tokens(text: &str) -> usize {
    if text.is_empty() || text.ends_with('\n') {
        count_tokens_or_max(text)
    } else {
        count_tokens_or_max(&format!("{text}\n"))
    }
}

/// Control per-file cascade lines without a change to the output or selected mode.
///
/// The character-budget walk is print-free. A batch token run still uses
/// `cascade_for_token_budget` for its first pass to preserve fitting stdout bytes.
/// That path can print in its fit arm, line fallback and serde cascade. The run
/// owns those notices, so its first pass must use `Quiet`. Count warnings always print.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CascadeLines {
    Print,
    Quiet,
}

/// Apply line-based truncation as a final fallback when all modes exceed the budget.
///
/// Emits a diagnostic to stderr and delegates to `truncate_to_token_budget`.
///
/// Use a source total only when it shares the core cutter's LF coordinates.
/// If the view itself retains lone CR, cut its original segments instead.
fn fallback_line_truncate(
    output: &str,
    language: Language,
    token_budget: usize,
    mode: Mode,
    known_token_count: Option<usize>,
    source_line_count: Option<usize>,
    lines: CascadeLines,
) -> anyhow::Result<(String, Mode)> {
    if lines == CascadeLines::Print {
        eprintln!(
            "[skim] token budget: all modes exceeded budget, applying line truncation ({} mode)",
            mode.name(),
        );
    }
    let truncated = if has_lone_cr(output) {
        let cut = raw_line_cut(output, Some(language), 0, |text| {
            count_served_tokens(text) <= token_budget
        });
        if count_served_tokens(&cut) > token_budget {
            elision_marker_line(
                Some(language),
                line_segments(output).count(),
                ElidedSide::Truncated,
                None,
            )
        } else {
            cut
        }
    } else {
        truncate_to_token_budget(
            output,
            language,
            token_budget,
            count_served_tokens,
            known_token_count,
            Some(ELISION_HINT),
            source_line_count,
        )?
    };
    // ADR-016 / ADR-011 class 1: when the budget is too tight to include the
    // remedy hint inline on stdout (compact marker form), emit it on stderr so
    // the reader always sees SKIM_PASSTHROUGH=1 regardless of how tight the
    // budget is.  Unconditional — not gated by SKIM_DEBUG.
    //
    // regression-6: use writeln! on the locked handle instead of eprintln! to
    // avoid panicking when fd 2 is broken (e.g. `2>&1 | head`); discard the
    // error — if stderr is closed there is nobody to disclose to.
    if lines == CascadeLines::Print && compact_marker_without_hint(&truncated, ELISION_HINT) {
        let _ = writeln!(
            std::io::stderr().lock(),
            "[skim] output truncated to the --tokens budget — {ELISION_HINT}"
        );
    }
    Ok((truncated, mode))
}

/// The views of one input for [`cascade_for_token_budget`]: the transform of
/// each mode, and the declaration counts for the signatures-or-types choice
/// (see [`walk_rungs`]). `kept` runs only when that choice comes up.
pub(crate) struct InputViews<F, K> {
    pub(crate) transform: F,
    pub(crate) kept: K,
}

/// Cascade through transformation modes until output fits within `token_budget`.
///
/// Tries each mode from `starting_mode` through increasingly aggressive modes.
/// If no mode fits, applies line-based truncation as a final fallback.
/// Diagnostics are emitted to stderr only when escalating beyond the starting mode.
///
/// `source_line_count` is absent when the source has lone CR. In that case
/// the fallback counts view lines, not source lines.
pub(crate) fn cascade_for_token_budget<F>(
    starting_mode: Mode,
    trunc: &TruncationOptions,
    token_budget: usize,
    language: Language,
    source_line_count: Option<usize>,
    lines: CascadeLines,
    views: InputViews<F, impl FnOnce() -> Option<KeptDeclarations>>,
) -> anyhow::Result<(String, Mode)>
where
    F: Fn(&TransformConfig) -> anyhow::Result<Option<String>>,
{
    let InputViews {
        transform: transform_fn,
        kept,
    } = views;
    // Serde-based languages produce at most 2 distinct outputs regardless of mode:
    // - Full/Minimal: original source (passthrough)
    // - Structure/Signatures/Types: structure-extracted (all identical)
    // Short-circuit to avoid up to 3 redundant parse+transform cycles.
    if language.is_serde_based() {
        return cascade_serde(
            starting_mode,
            trunc,
            token_budget,
            language,
            source_line_count,
            lines,
            &transform_fn,
        );
    }

    let mut last_token_count = None;
    let walk = walk_rungs(
        starting_mode.cascade_from_here(),
        trunc,
        &transform_fn,
        |output: &String| output.trim().is_empty(),
        |_, output| {
            let count = count_served_tokens(output);
            last_token_count = Some(count);
            count <= token_budget
        },
        prefers_types(starting_mode, kept),
    )?;
    match walk {
        RungWalk::Fits { mode, rung } => {
            if lines == CascadeLines::Print && mode != starting_mode {
                eprintln!(
                    "[skim] token budget: escalated from {} to {} mode ({} tokens)",
                    starting_mode.name(),
                    mode.name(),
                    last_token_count.unwrap_or(0),
                );
            }
            Ok((rung, mode))
        }
        RungWalk::NoneFits { mode, rung } => fallback_line_truncate(
            &rung,
            language,
            token_budget,
            mode,
            last_token_count,
            source_line_count,
            lines,
        ),
        RungWalk::AllEmpty => {
            let raw = transform_fn(&build_config(Mode::Full, trunc))?.unwrap_or_default();
            if raw.trim().is_empty() {
                return Ok((String::new(), starting_mode));
            }
            // The text is the raw file, so the served view is `full` (#681).
            fallback_line_truncate(
                &raw,
                language,
                token_budget,
                Mode::Full,
                None,
                source_line_count,
                lines,
            )
        }
        RungWalk::NoOutput => Err(anyhow::anyhow!(NO_OUTPUT_MSG)),
    }
}

/// Result of the common, print-free mode walk. Empty views never satisfy a budget.
#[derive(Debug)]
pub(crate) enum RungWalk<R> {
    Fits { mode: Mode, rung: R },
    NoneFits { mode: Mode, rung: R },
    AllEmpty,
    NoOutput,
}

/// Walk `modes` in order and return the first non-empty view that fits, with
/// one choice between signatures and types (below).
///
/// # Design Decision (#683)
/// Structure and the views above it keep every declaration, so the first of
/// them that fits is served. Signatures and types each drop a kind of
/// declaration: signatures keeps callables, types keeps type definitions.
/// When the walk steps down and signatures fits, it also tries types, and it
/// serves types when types fits and `prefer_types` says that types keeps more
/// declarations. A tie, or no count, serves signatures. The rule is fixed, so
/// one file gives the same view on every run, and the notice names it.
/// `prefer_types` runs only when both views come up.
pub(crate) fn walk_rungs<R>(
    modes: &[Mode],
    trunc: &TruncationOptions,
    mut transform: impl FnMut(&TransformConfig) -> anyhow::Result<Option<R>>,
    is_empty: impl Fn(&R) -> bool,
    mut fits: impl FnMut(Mode, &R) -> bool,
    prefer_types: impl FnOnce() -> bool,
) -> anyhow::Result<RungWalk<R>> {
    let mut last = None;
    let mut saw_empty = false;
    let mut prefer_types = Some(prefer_types);
    for (idx, &mode) in modes.iter().enumerate() {
        let Some(rung) = transform(&build_config(mode, trunc))? else {
            continue;
        };
        if is_empty(&rung) {
            saw_empty = true;
            continue;
        }
        if fits(mode, &rung) {
            let types_next = mode == Mode::Signatures && modes.get(idx + 1) == Some(&Mode::Types);
            if types_next && prefer_types.take().is_some_and(|prefer| prefer()) {
                // Hold at most two views while types is measured.
                drop(last.take());
                if let Some(types) = transform(&build_config(Mode::Types, trunc))?
                    && !is_empty(&types)
                    && fits(Mode::Types, &types)
                {
                    return Ok(RungWalk::Fits {
                        mode: Mode::Types,
                        rung: types,
                    });
                }
                // `fits` can keep state for the rung it measured last (the
                // run walk keeps the counted text): measure signatures again.
                let refit = fits(mode, &rung);
                debug_assert!(refit, "a view that fit once fits again");
            }
            return Ok(RungWalk::Fits { mode, rung });
        }
        last = Some((mode, rung));
    }
    Ok(match last {
        Some((mode, rung)) => RungWalk::NoneFits { mode, rung },
        None if saw_empty => RungWalk::AllEmpty,
        None => RungWalk::NoOutput,
    })
}

/// The `prefer_types` test of a walk that starts at `requested`: true when the
/// walk steps down to signatures (the reader did not ask for signatures) and
/// the types view keeps more declarations (#683).
pub(crate) fn prefers_types(
    requested: Mode,
    kept: impl FnOnce() -> Option<KeptDeclarations>,
) -> impl FnOnce() -> bool {
    move || requested != Mode::Signatures && kept().is_some_and(|k| k.types > k.signatures)
}

/// A transform with its source coordinates and parse quality.
#[derive(Debug)]
pub(crate) struct CharBudgetRung {
    pub(crate) text: String,
    pub(crate) line_map: Option<Vec<usize>>,
    pub(crate) has_errors: bool,
    pub(crate) degraded: bool,
}

pub(crate) type CharBudgetOutcome = RungWalk<CharBudgetRung>;

/// Serde structure, signatures and types produce the same view. Only a raw
/// starting mode has a second distinct rung.
pub(crate) fn serde_rungs(mode: Mode) -> &'static [Mode] {
    match mode {
        Mode::Full => &[Mode::Full, Mode::Structure],
        Mode::Minimal => &[Mode::Minimal, Mode::Structure],
        Mode::Pseudo => &[Mode::Pseudo, Mode::Structure],
        Mode::Structure => &[Mode::Structure],
        Mode::Signatures => &[Mode::Signatures],
        Mode::Types => &[Mode::Types],
    }
}

/// Select the first non-empty, non-degraded view that fits the measured limit.
///
/// Step-down can remove whole declaration kinds. It uses the mode order, with
/// one choice between signatures and types (see [`walk_rungs`], #683). The
/// caller measures annotated characters and the exact notice.
/// This path prints nothing and never counts tokens.
pub(crate) fn select_for_char_budget(
    trunc: &TruncationOptions,
    language: Language,
    mut transform: impl FnMut(&TransformConfig) -> anyhow::Result<Option<CharBudgetRung>>,
    mut measure: impl FnMut(Mode, &CharBudgetRung) -> usize,
    kept: impl FnOnce() -> Option<KeptDeclarations>,
) -> anyhow::Result<CharBudgetOutcome> {
    let modes = if language.is_serde_based() {
        serde_rungs(Mode::Structure)
    } else {
        Mode::Structure.cascade_from_here()
    };
    walk_rungs(
        modes,
        trunc,
        |config| Ok(transform(config)?.filter(|rung| !rung.degraded)),
        |rung| rung.text.trim().is_empty(),
        |mode, rung| {
            trunc
                .char_budget
                .is_some_and(|limit| measure(mode, rung) < limit)
        },
        prefers_types(Mode::Structure, kept),
    )
}

/// Serde-based cascade short-circuit for `cascade_for_token_budget`.
///
/// Serde languages (JSON, YAML, TOML) produce at most two distinct outputs:
/// passthrough (Full/Minimal) and structure-extracted (Structure/Signatures/Types).
/// This avoids up to 3 redundant parse+transform cycles in the generic cascade.
fn cascade_serde<F>(
    starting_mode: Mode,
    trunc: &TruncationOptions,
    token_budget: usize,
    language: Language,
    source_line_count: Option<usize>,
    lines: CascadeLines,
    transform_fn: &F,
) -> anyhow::Result<(String, Mode)>
where
    F: Fn(&TransformConfig) -> anyhow::Result<Option<String>>,
{
    let config = build_config(starting_mode, trunc);
    let first_output = transform_fn(&config)?.ok_or_else(|| anyhow::anyhow!(NO_OUTPUT_MSG))?;

    let first_tokens = count_served_tokens(&first_output);
    if first_tokens <= token_budget {
        return Ok((first_output, starting_mode));
    }

    // If starting at Full/Minimal/Pseudo, try structure-extracted (the only other distinct output)
    if serde_rungs(starting_mode).len() > 1 {
        let structure_config = build_config(Mode::Structure, trunc);
        if let Some(extracted) = transform_fn(&structure_config)? {
            let extracted_tokens = count_served_tokens(&extracted);
            if extracted_tokens <= token_budget {
                if lines == CascadeLines::Print {
                    eprintln!(
                        "[skim] token budget: escalated from {} to structure mode ({} tokens)",
                        starting_mode.name(),
                        extracted_tokens,
                    );
                }
                return Ok((extracted, Mode::Structure));
            }
            return fallback_line_truncate(
                &extracted,
                language,
                token_budget,
                Mode::Structure,
                Some(extracted_tokens),
                source_line_count,
                lines,
            );
        }
    }

    // Starting mode was already Structure/Signatures/Types, or structure extraction
    // returned None (defensive). Fall back to line truncation on the first output.
    fallback_line_truncate(
        &first_output,
        language,
        token_budget,
        starting_mode,
        Some(first_tokens),
        source_line_count,
        lines,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens;

    #[test]
    fn character_walk_requires_measure_below_limit() {
        let trunc = TruncationOptions {
            char_budget: Some(10),
            ..Default::default()
        };
        for (size, fits) in [(9, true), (10, false)] {
            let outcome = select_for_char_budget(
                &trunc,
                Language::Rust,
                |_| {
                    Ok(Some(CharBudgetRung {
                        text: "x".repeat(size),
                        line_map: None,
                        has_errors: false,
                        degraded: false,
                    }))
                },
                |_, rung| rung.text.chars().count(),
                || None,
            )
            .unwrap();
            match outcome {
                RungWalk::Fits { mode, .. } if fits => assert_eq!(mode, Mode::Structure),
                RungWalk::NoneFits { mode, .. } if !fits => assert_eq!(mode, Mode::Types),
                other => panic!("unexpected outcome for measure {size}: {other:?}"),
            }
        }
    }

    #[test]
    fn character_walk_uses_first_fit_and_last_nonempty_rung() {
        let trunc = TruncationOptions {
            char_budget: Some(10),
            ..Default::default()
        };
        for (sizes, fits, expected) in [
            ([20, 5, 2], true, Mode::Signatures),
            ([20, 15, 2], true, Mode::Types),
            ([20, 0, 0], false, Mode::Structure),
            ([20, 15, 12], false, Mode::Types),
        ] {
            let outcome = select_for_char_budget(
                &trunc,
                Language::Rust,
                |config| {
                    let index = Mode::Structure
                        .cascade_from_here()
                        .iter()
                        .position(|&m| m == config.mode)
                        .unwrap();
                    Ok(Some(CharBudgetRung {
                        text: "x".repeat(sizes[index]),
                        line_map: None,
                        has_errors: false,
                        degraded: false,
                    }))
                },
                |_, rung| rung.text.chars().count(),
                || None,
            )
            .unwrap();
            match outcome {
                RungWalk::Fits { mode, .. } if fits => assert_eq!(mode, expected),
                RungWalk::NoneFits { mode, .. } if !fits => assert_eq!(mode, expected),
                other => panic!("unexpected outcome for sizes {sizes:?}: {other:?}"),
            }
        }
    }

    #[test]
    fn character_walk_skips_degraded_views_and_distinguishes_empty_from_absent() {
        let trunc = TruncationOptions {
            char_budget: Some(10),
            ..Default::default()
        };
        for degraded in [false, true] {
            let outcome = select_for_char_budget(
                &trunc,
                Language::Rust,
                |_| {
                    Ok(Some(CharBudgetRung {
                        text: String::new(),
                        line_map: None,
                        has_errors: false,
                        degraded,
                    }))
                },
                |_, _| 0,
                || None,
            )
            .unwrap();
            assert!(if degraded {
                matches!(outcome, RungWalk::NoOutput)
            } else {
                matches!(outcome, RungWalk::AllEmpty)
            });
        }
    }

    #[test]
    fn serde_character_walk_runs_only_structure() {
        let trunc = TruncationOptions {
            char_budget: Some(10),
            ..Default::default()
        };
        let mut calls = Vec::new();
        let outcome = select_for_char_budget(
            &trunc,
            Language::Json,
            |config| {
                calls.push(config.mode);
                Ok(Some(CharBudgetRung {
                    text: "x".repeat(20),
                    line_map: None,
                    has_errors: false,
                    degraded: false,
                }))
            },
            |_, rung| rung.text.len(),
            || None,
        )
        .unwrap();
        assert_eq!(calls, [Mode::Structure]);
        assert!(matches!(
            outcome,
            RungWalk::NoneFits {
                mode: Mode::Structure,
                ..
            }
        ));
    }

    #[test]
    fn token_and_character_walks_select_the_same_mock_rung() {
        for sizes in [[20, 5, 2], [20, 15, 2], [0, 0, 0]] {
            let transform = |config: &TransformConfig| {
                let size = if config.mode == Mode::Full {
                    0
                } else {
                    sizes[Mode::Structure
                        .cascade_from_here()
                        .iter()
                        .position(|&m| m == config.mode)
                        .unwrap()]
                };
                Ok(Some("word ".repeat(size)))
            };
            let trunc = TruncationOptions {
                char_budget: Some(10),
                ..Default::default()
            };
            let (_, token_mode) = cascade_for_token_budget(
                Mode::Structure,
                &trunc,
                9,
                Language::Rust,
                Some(1),
                CascadeLines::Print,
                InputViews {
                    transform,
                    kept: || None,
                },
            )
            .unwrap();
            let chars = select_for_char_budget(
                &trunc,
                Language::Rust,
                |config| {
                    Ok(transform(config)?.map(|text| CharBudgetRung {
                        text,
                        line_map: None,
                        has_errors: false,
                        degraded: false,
                    }))
                },
                |_, rung| rung.text.split_whitespace().count(),
                || None,
            )
            .unwrap();
            let char_mode = match chars {
                RungWalk::Fits { mode, .. } => mode,
                RungWalk::AllEmpty => Mode::Structure,
                other => panic!("unexpected outcome: {other:?}"),
            };
            assert_eq!(token_mode, char_mode);
        }
    }

    /// Mock transform: returns the first N words from source for the matching mode.
    fn mock_transform<'a>(
        source: &'a str,
        mode_sizes: &'a [(Mode, usize)],
    ) -> impl Fn(&TransformConfig) -> anyhow::Result<Option<String>> + 'a {
        move |config: &TransformConfig| {
            for &(mode, size) in mode_sizes {
                if config.mode == mode {
                    let words: Vec<&str> = source.split_whitespace().take(size).collect();
                    return Ok(Some(words.join(" ")));
                }
            }
            Ok(None)
        }
    }

    /// Notice control must not change bytes, modes, or errors in any cascade arm.
    #[test]
    fn quiet_and_print_preserve_every_cascade_outcome() {
        use Mode::{Full, Signatures, Structure, Types};
        type Case = (Language, Mode, &'static [(Mode, usize)]);
        let cases: &[Case] = &[
            (Language::Rust, Structure, &[(Structure, 1)]),
            (Language::Rust, Structure, &[(Signatures, 1)]),
            (
                Language::Rust,
                Structure,
                &[(Structure, 30), (Signatures, 1)],
            ),
            (
                Language::Rust,
                Structure,
                &[(Structure, 30), (Signatures, 30), (Types, 30)],
            ),
            (Language::Rust, Structure, &[(Structure, 0), (Full, 30)]),
            (Language::Rust, Structure, &[(Structure, 0), (Full, 0)]),
            (Language::Rust, Structure, &[(Structure, 0)]),
            (Language::Rust, Structure, &[]),
            (Language::Json, Full, &[(Full, 1)]),
            (Language::Json, Full, &[(Full, 30), (Structure, 1)]),
            (Language::Json, Full, &[(Full, 30), (Structure, 30)]),
            (Language::Json, Full, &[(Full, 30)]),
            (Language::Yaml, Structure, &[(Structure, 30)]),
            (Language::Toml, Full, &[]),
            (Language::Json, Full, &[(Full, 0)]),
        ];
        let source = "word ".repeat(40);
        let trunc = TruncationOptions::default();
        for &(language, start, sizes) in cases {
            let run = |lines| {
                cascade_for_token_budget(
                    start,
                    &trunc,
                    5,
                    language,
                    Some(100),
                    lines,
                    InputViews {
                        transform: mock_transform(&source, sizes),
                        kept: || None,
                    },
                )
                .map_err(|error| error.to_string())
            };
            assert_eq!(
                run(CascadeLines::Quiet),
                run(CascadeLines::Print),
                "{language:?} {start:?} {sizes:?}"
            );
        }
        for language in [Language::Rust, Language::Json] {
            let run = |lines| {
                cascade_for_token_budget(
                    Structure,
                    &trunc,
                    5,
                    language,
                    Some(100),
                    lines,
                    InputViews {
                        transform: |_: &TransformConfig| Err(anyhow::anyhow!("transform failed")),
                        kept: || None,
                    },
                )
                .map_err(|error| error.to_string())
            };
            assert_eq!(run(CascadeLines::Quiet), Err("transform failed".to_owned()));
            assert_eq!(run(CascadeLines::Quiet), run(CascadeLines::Print));
        }
    }

    #[test]
    fn test_cascade_returns_first_mode_when_within_budget() {
        // Structure output = 3 tokens, budget = 10 → no escalation
        let source = "word1 word2 word3 word4 word5 word6 word7 word8 word9 word10";
        let mode_sizes = vec![
            (Mode::Structure, 3),
            (Mode::Signatures, 2),
            (Mode::Types, 1),
        ];
        let transform = mock_transform(source, &mode_sizes);

        let trunc = TruncationOptions::default();

        let (output, mode_used) = cascade_for_token_budget(
            Mode::Structure,
            &trunc,
            10,
            Language::TypeScript,
            Some(100),
            CascadeLines::Print,
            InputViews {
                transform,
                kept: || None,
            },
        )
        .unwrap();

        assert_eq!(mode_used, Mode::Structure);
        assert_eq!(output, "word1 word2 word3");
    }

    #[test]
    fn test_cascade_escalates_to_more_aggressive_mode() {
        // Structure = 20 tokens (over budget), Signatures = 8 (within budget)
        let source = "a b c d e f g h i j k l m n o p q r s t";
        let mode_sizes = vec![
            (Mode::Structure, 20),
            (Mode::Signatures, 8),
            (Mode::Types, 3),
        ];
        let transform = mock_transform(source, &mode_sizes);
        let trunc = TruncationOptions::default();

        let (_output, mode_used) = cascade_for_token_budget(
            Mode::Structure,
            &trunc,
            10,
            Language::TypeScript,
            Some(100),
            CascadeLines::Print,
            InputViews {
                transform,
                kept: || None,
            },
        )
        .unwrap();

        assert_eq!(mode_used, Mode::Signatures);
    }

    #[test]
    fn test_cascade_falls_through_to_line_truncation() {
        // All modes exceed budget → should hit line truncation fallback
        let source = "a b c d e f g h i j k l m n o p q r s t";
        let mode_sizes = vec![
            (Mode::Structure, 20),
            (Mode::Signatures, 15),
            (Mode::Types, 12),
        ];
        let transform = mock_transform(source, &mode_sizes);
        let trunc = TruncationOptions::default();

        let (output, mode_used) = cascade_for_token_budget(
            Mode::Structure,
            &trunc,
            5,
            Language::TypeScript,
            Some(100),
            CascadeLines::Print,
            InputViews {
                transform,
                kept: || None,
            },
        )
        .unwrap();

        // Should use the most aggressive mode that produced output
        assert_eq!(mode_used, Mode::Types);
        // ADR-011 class 1 / #317: when no content fits within budget even after
        // line truncation, the compact elision marker is still emitted (never empty).
        // The marker alone may exceed budget=5; that is acceptable — disclosure beats
        // the budget. Old assertion `output.is_empty()` encoded the pre-ADR-011 silent-
        // loss behavior and is now wrong.
        let token_count = tokens::count_tokens(&output).unwrap_or(usize::MAX);
        assert!(
            token_count <= 5 || output.contains("truncated"),
            "Final output should be within budget or contain elision marker, got {} tokens: {:?}",
            token_count,
            output
        );
    }

    #[test]
    fn test_cascade_single_mode_types() {
        // Starting at Types → only one mode in cascade, must fit or truncate
        let source = "a b c d e f g h i j";
        let mode_sizes = vec![(Mode::Types, 5)];
        let transform = mock_transform(source, &mode_sizes);

        let trunc = TruncationOptions::default();

        let (output, mode_used) = cascade_for_token_budget(
            Mode::Types,
            &trunc,
            10,
            Language::TypeScript,
            Some(100),
            CascadeLines::Print,
            InputViews {
                transform,
                kept: || None,
            },
        )
        .unwrap();

        assert_eq!(mode_used, Mode::Types);
        assert_eq!(output, "a b c d e");
    }

    #[test]
    fn test_cascade_errors_when_no_mode_produces_output() {
        // All modes return None → should error
        let transform = |_config: &TransformConfig| -> anyhow::Result<Option<String>> { Ok(None) };

        let trunc = TruncationOptions::default();

        let result = cascade_for_token_budget(
            Mode::Structure,
            &trunc,
            100,
            Language::TypeScript,
            Some(100),
            CascadeLines::Print,
            InputViews {
                transform,
                kept: || None,
            },
        );

        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("no transformation mode produced output"),
        );
    }

    // ── Serde cascade path tests ────────────────────────────────────────

    #[test]
    fn test_serde_cascade_returns_starting_mode_when_within_budget() {
        // Serde language (JSON) with Full mode output fitting within budget
        let source = "a b c d e f g h i j";
        let mode_sizes = vec![(Mode::Full, 5), (Mode::Structure, 3)];
        let transform = mock_transform(source, &mode_sizes);

        let trunc = TruncationOptions::default();

        let (output, mode_used) = cascade_for_token_budget(
            Mode::Full,
            &trunc,
            10,
            Language::Json,
            Some(100),
            CascadeLines::Print,
            InputViews {
                transform,
                kept: || None,
            },
        )
        .unwrap();

        assert_eq!(mode_used, Mode::Full);
        assert_eq!(output, "a b c d e");
    }

    #[test]
    fn test_serde_cascade_escalates_from_full_to_structure() {
        // Serde language: Full mode exceeds budget, Structure fits
        let source = "a b c d e f g h i j k l m n o p q r s t";
        let mode_sizes = vec![(Mode::Full, 20), (Mode::Structure, 5)];
        let transform = mock_transform(source, &mode_sizes);
        let trunc = TruncationOptions::default();

        let (output, mode_used) = cascade_for_token_budget(
            Mode::Full,
            &trunc,
            10,
            Language::Json,
            Some(100),
            CascadeLines::Print,
            InputViews {
                transform,
                kept: || None,
            },
        )
        .unwrap();

        assert_eq!(mode_used, Mode::Structure);
        assert_eq!(output, "a b c d e");
    }

    #[test]
    fn test_serde_cascade_full_to_structure_exceeds_falls_to_truncation() {
        // Serde language: both Full and Structure exceed budget, falls to line truncation
        let source = "a b c d e f g h i j k l m n o p q r s t";
        let mode_sizes = vec![(Mode::Full, 20), (Mode::Structure, 15)];
        let transform = mock_transform(source, &mode_sizes);

        let trunc = TruncationOptions::default();

        let (output, mode_used) = cascade_for_token_budget(
            Mode::Full,
            &trunc,
            5,
            Language::Json,
            Some(100),
            CascadeLines::Print,
            InputViews {
                transform,
                kept: || None,
            },
        )
        .unwrap();

        assert_eq!(mode_used, Mode::Structure);
        // ADR-011 class 1 / #317: compact elision marker always emitted when no content
        // fits; may exceed budget=5. Old `output.is_empty()` encoded silent-loss behavior.
        let token_count = tokens::count_tokens(&output).unwrap_or(usize::MAX);
        assert!(
            token_count <= 5 || output.contains("truncated"),
            "Expected within budget or elision marker, got {} tokens: {:?}",
            token_count,
            output
        );
    }

    #[test]
    fn test_serde_cascade_structure_start_exceeds_falls_to_truncation() {
        // Serde language starting at Structure: exceeds budget, falls to line truncation
        let source = "a b c d e f g h i j k l m n o p q r s t";
        let mode_sizes = vec![(Mode::Structure, 20)];
        let transform = mock_transform(source, &mode_sizes);

        let trunc = TruncationOptions::default();

        let (output, mode_used) = cascade_for_token_budget(
            Mode::Structure,
            &trunc,
            5,
            Language::Yaml,
            Some(100),
            CascadeLines::Print,
            InputViews {
                transform,
                kept: || None,
            },
        )
        .unwrap();

        assert_eq!(mode_used, Mode::Structure);
        // ADR-011 class 1 / #317: compact elision marker always emitted when no content
        // fits; may exceed budget=5. Old `output.is_empty()` encoded silent-loss behavior.
        let token_count = tokens::count_tokens(&output).unwrap_or(usize::MAX);
        assert!(
            token_count <= 5 || output.contains("truncated"),
            "Expected within budget or elision marker, got {} tokens: {:?}",
            token_count,
            output
        );
    }

    #[test]
    fn test_serde_cascade_errors_when_no_output() {
        // Serde language where transform returns None for starting mode
        let transform = |_config: &TransformConfig| -> anyhow::Result<Option<String>> { Ok(None) };

        let trunc = TruncationOptions::default();

        let result = cascade_for_token_budget(
            Mode::Full,
            &trunc,
            100,
            Language::Toml,
            Some(100),
            CascadeLines::Print,
            InputViews {
                transform,
                kept: || None,
            },
        );

        assert!(result.is_err());
        assert!(
            result
                .unwrap_err()
                .to_string()
                .contains("no transformation mode produced output"),
        );
    }

    // ── compact_marker_without_hint unit tests ──────────────────────────────────

    #[test]
    fn compact_marker_without_hint_bare_marker_is_true() {
        // A bare compact marker (no hint) → true; the caller must emit the hint on stderr.
        assert!(compact_marker_without_hint(
            "// ... (12 lines truncated)",
            ELISION_HINT
        ));
        assert!(compact_marker_without_hint(
            "// ... (1 line truncated)",
            ELISION_HINT
        ));
    }

    #[test]
    fn compact_marker_without_hint_full_marker_is_false() {
        // Full marker already carries the hint → no need to emit it again on stderr.
        let full = format!("fn foo() {{}}\n// ... (3 lines truncated) — {ELISION_HINT}");
        assert!(!compact_marker_without_hint(&full, ELISION_HINT));
    }

    #[test]
    fn compact_marker_without_hint_no_marker_is_false() {
        // No elision marker at all → not a compact-form case.
        assert!(!compact_marker_without_hint("fn foo() {}", ELISION_HINT));
    }

    #[test]
    fn compact_marker_without_hint_empty_is_false() {
        // Empty output → false; no marker to classify.
        assert!(!compact_marker_without_hint("", ELISION_HINT));
    }

    // ── rust-2: #511 literal-aware marker vocabulary ────────────────────────

    #[test]
    fn compact_marker_without_hint_cut_inside_string_literal_is_true() {
        // #511 extended the marker vocabulary: when the cut falls inside a string
        // literal the marker reads "lines truncated; cut inside a string literal)"
        // (no closing ')' after 'truncated').  The old whole-buffer scan for
        // "lines truncated)" missed this form; the new last-line scan finds it.
        assert!(compact_marker_without_hint(
            "fn foo() {}\n// ... (3 lines truncated; cut inside a string literal)",
            ELISION_HINT
        ));
    }

    #[test]
    fn compact_marker_without_hint_cut_inside_code_fence_is_true() {
        // Same as above but the "cut inside a code fence" variant.
        assert!(compact_marker_without_hint(
            "# heading\n# ... (7 lines truncated; cut inside a code fence)",
            ELISION_HINT
        ));
    }

    #[test]
    fn compact_marker_without_hint_hint_in_file_content_still_fires() {
        // rust-2 second defect: if the file content contains the literal hint
        // string, the old whole-buffer `has_hint` check would return true and
        // suppress the stderr remedy even though the last-line marker is compact.
        //
        // This output simulates a file that documents the hint (like CLAUDE.md or
        // process.rs) followed by a compact elision marker on the last line.
        let output =
            format!("// Example: {ELISION_HINT}\nfn foo() {{}}\n// ... (5 lines truncated)");
        // has_hint must be false because the hint is NOT on the last line.
        assert!(
            compact_marker_without_hint(&output, ELISION_HINT),
            "compact_marker_without_hint must return true even when hint text \
             appears earlier in the output (only the last line should be scanned)"
        );
    }

    #[test]
    fn compact_marker_without_hint_hint_on_last_line_with_marker_is_false() {
        // Sanity: a full marker (hint ON the last line alongside the count)
        // must still return false so we do not double-emit the hint on stderr.
        let full = format!("fn foo() {{}}\n// ... (3 lines truncated) — {ELISION_HINT}");
        assert!(
            !compact_marker_without_hint(&full, ELISION_HINT),
            "full marker (hint on last line) must not trigger the stderr remedy"
        );
    }

    // ── Empty-output skip tests (RED fixture regression) ────────────────────

    #[test]
    fn test_cascade_empty_escalated_mode_falls_to_truncation() {
        // Mirrors the RED CLI fixture: structure mode is over-budget and every
        // escalated mode (Signatures, Types) returns Ok(Some("")) — e.g. a Rust
        // file that has fn items but no type declarations.  The empty modes must
        // be skipped; the non-empty structure output is line-truncated instead.
        let long_output = "a b c d e f g h i j k l m n o p q r s t u v w x y z";
        let transform = move |config: &TransformConfig| -> anyhow::Result<Option<String>> {
            match config.mode {
                Mode::Structure => Ok(Some(long_output.to_string())),
                // Escalated modes produce empty output (no type/signature nodes).
                Mode::Signatures | Mode::Types => Ok(Some(String::new())),
                _ => Ok(None),
            }
        };

        let trunc = TruncationOptions::default();

        let (output, _mode_used) = cascade_for_token_budget(
            Mode::Structure,
            &trunc,
            5,
            Language::Rust,
            Some(100),
            CascadeLines::Print,
            InputViews {
                transform,
                kept: || None,
            },
        )
        .unwrap();

        // #317 / ADR-011: result must be non-empty and carry the elision marker.
        assert!(
            !output.is_empty(),
            "Output must not be empty when empty modes are skipped and fallback truncates",
        );
        assert!(
            output.contains("truncated"),
            "Elision marker must be present; got: {:?}",
            output,
        );
    }

    #[test]
    fn test_cascade_all_modes_empty_output_falls_back_to_raw_source() {
        // All structural modes (Structure, Signatures, Types) return Ok(Some(""))
        // for a non-empty source (e.g. a comment-only file). The cascade must
        // recover via Mode::Full and line-truncate the raw source.
        let raw_source = "// line 1\n// line 2\n// line 3\n// line 4\n// line 5\n\
                          // line 6\n// line 7\n// line 8\n// line 9\n// line 10\n";
        let transform = move |config: &TransformConfig| -> anyhow::Result<Option<String>> {
            match config.mode {
                // Structural modes produce nothing (all comments, no declarations).
                Mode::Structure | Mode::Signatures | Mode::Types => Ok(Some(String::new())),
                // Full mode returns the raw source (as the real transform would).
                Mode::Full => Ok(Some(raw_source.to_string())),
                _ => Ok(None),
            }
        };

        let trunc = TruncationOptions::default();

        // Budget of 5 tokens — the raw source exceeds it, so line-truncation applies.
        let result = cascade_for_token_budget(
            Mode::Structure,
            &trunc,
            5,
            Language::Rust,
            Some(100),
            CascadeLines::Print,
            InputViews {
                transform,
                kept: || None,
            },
        );

        let (output, _mode_used) = result.expect("should not error when raw source is available");
        assert!(
            !output.is_empty(),
            "output must be non-empty when raw source is used as fallback; got: {output:?}",
        );
    }

    #[test]
    fn test_cascade_empty_intermediate_mode_uses_later_non_empty_mode() {
        // Signatures returns Ok(Some("")) (empty intermediate), but Types is
        // non-empty and within budget — the cascade must skip the empty mode and
        // return the Types output.
        let long_output = "a b c d e f g h i j k l m n o p q r s t";
        let transform = move |config: &TransformConfig| -> anyhow::Result<Option<String>> {
            match config.mode {
                Mode::Structure => Ok(Some(long_output.to_string())),
                // Empty intermediate — must be skipped.
                Mode::Signatures => Ok(Some(String::new())),
                // Later mode is non-empty and within budget.
                Mode::Types => Ok(Some("type Foo = u32;".to_string())),
                _ => Ok(None),
            }
        };

        let trunc = TruncationOptions::default();

        // Budget of 10 tokens: Structure exceeds it, Signatures is empty (skipped),
        // Types ("type Foo = u32;" ≈ 6 tokens) fits.
        let (output, mode_used) = cascade_for_token_budget(
            Mode::Structure,
            &trunc,
            10,
            Language::Rust,
            Some(100),
            CascadeLines::Print,
            InputViews {
                transform,
                kept: || None,
            },
        )
        .unwrap();

        assert_eq!(
            mode_used,
            Mode::Types,
            "Should have escalated to Types mode"
        );
        assert_eq!(output, "type Foo = u32;");
    }

    /// A walk over views of the given lengths. A view fits when its length is at
    /// most `limit`. Returns the served mode and the last mode `fits` measured.
    fn walk_lengths(
        lengths: &[(Mode, usize)],
        limit: usize,
        prefer_types: impl FnOnce() -> bool,
    ) -> (Option<Mode>, Option<Mode>) {
        let mut last_measured = None;
        let walk = walk_rungs(
            Mode::Structure.cascade_from_here(),
            &TruncationOptions::default(),
            |config| {
                Ok(lengths
                    .iter()
                    .find(|(mode, _)| *mode == config.mode)
                    .map(|&(_, len)| "x".repeat(len)))
            },
            |text: &String| text.is_empty(),
            |mode, text| {
                last_measured = Some(mode);
                text.len() <= limit
            },
            prefer_types,
        )
        .unwrap();
        let served = match walk {
            RungWalk::Fits { mode, .. } => Some(mode),
            _ => None,
        };
        (served, last_measured)
    }

    /// #683: when the walk steps down and both signatures and types fit, it
    /// serves types only when `prefer_types` says types keeps more.
    #[test]
    fn step_down_serves_types_when_it_fits_and_keeps_more() {
        use Mode::{Signatures, Structure, Types};
        let views = [(Structure, 50), (Signatures, 2), (Types, 9)];
        assert_eq!(
            walk_lengths(&views, 10, || true),
            (Some(Types), Some(Types))
        );
        assert_eq!(
            walk_lengths(&views, 10, || false),
            (Some(Signatures), Some(Signatures))
        );
        // Types does not fit: signatures is served and measured last again,
        // so a `fits` with state holds the signatures text.
        assert_eq!(
            walk_lengths(&views, 5, || true),
            (Some(Signatures), Some(Signatures))
        );
        // An empty types view never wins.
        let empty_types = [(Structure, 50), (Signatures, 2), (Types, 0)];
        assert_eq!(walk_lengths(&empty_types, 10, || true).0, Some(Signatures));
    }

    /// #683: the choice comes up only when signatures fits, so structure and
    /// the walk without a signatures fit never ask for the counts.
    #[test]
    fn step_down_asks_for_counts_only_when_signatures_fits() {
        use Mode::{Signatures, Structure, Types};
        let never = || -> bool { panic!("the counts were asked for") };
        let fits_at_structure = [(Structure, 5), (Signatures, 2), (Types, 9)];
        assert_eq!(
            walk_lengths(&fits_at_structure, 10, never).0,
            Some(Structure)
        );
        let fits_at_types = [(Structure, 50), (Signatures, 20), (Types, 9)];
        assert_eq!(walk_lengths(&fits_at_types, 10, never).0, Some(Types));
    }

    /// #683: a request for signatures is never changed, a tie keeps
    /// signatures, and no count keeps the mode order.
    #[test]
    fn prefers_types_needs_a_step_down_and_more_type_declarations() {
        let kept = |signatures, types| move || Some(KeptDeclarations { signatures, types });
        assert!(prefers_types(Mode::Structure, kept(1, 39))());
        assert!(!prefers_types(Mode::Structure, kept(5, 5))());
        assert!(!prefers_types(Mode::Structure, kept(9, 2))());
        assert!(!prefers_types(Mode::Structure, || None)());
        assert!(!prefers_types(
            Mode::Signatures,
            || -> Option<KeptDeclarations> { panic!("a signatures request needs no count") }
        )());
        assert!(prefers_types(Mode::Full, kept(0, 1))());
    }
}
