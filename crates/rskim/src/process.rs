//! Single-file processing pipeline.
//!
//! Handles reading, transforming, caching, and outputting a single file or
//! stdin stream. Multi-file orchestration lives in [`crate::multi`].

use std::fs;
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;

use rskim_core::{
    ElidedSide, Language, Mode, Parser, TransformConfig, declarations, detect_language_from_path,
    elision_marker_line, simple_last_line_truncate_with_start, simple_line_truncate,
    transform_auto_with_config, transform_with_line_map, transform_with_line_map_for_path,
};

use crate::output::ELISION_HINT;
use crate::symbol::{self, SymbolRead};
use crate::{cache, cascade, cascade::TruncationOptions, tokens};

/// Maximum input size to prevent memory exhaustion (50MB)
const MAX_INPUT_SIZE: usize = 50 * 1024 * 1024;

/// Options for processing a single file
#[derive(Debug, Clone, Copy)]
pub(crate) struct ProcessOptions {
    /// Transformation mode
    pub(crate) mode: Mode,
    /// Explicit language override (None for auto-detection)
    pub(crate) explicit_lang: Option<Language>,
    /// Whether to use cache
    pub(crate) use_cache: bool,
    /// Whether to compute token statistics (for --show-stats)
    pub(crate) show_stats: bool,
    /// Line, token and default-character limits
    pub(crate) trunc: TruncationOptions,
    /// Whether to annotate output with source line numbers (`--line-numbers` / `-n`)
    pub(crate) line_numbers: bool,
    /// Whether this file is one input of a multi-file run (explicit file list,
    /// directory walk, or glob expansion).
    ///
    /// Batch runs emit ONE aggregate lossy-view marker for the whole run
    /// (`multi.rs`), not one per file, so the marginal disclosure cost the
    /// ADR-001 guard should charge a single file is zero. Single-file and stdin
    /// runs emit their own marker from `write_result_and_stats` and must pay
    /// for it. See [`view_notice_absolute`].
    pub(crate) batch: bool,
}

/// A raw line slice with no marker or line numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RawWindow {
    Head(usize),
    Tail(usize),
}

impl RawWindow {
    /// Select the requested LF-delimited lines, with the original terminators.
    pub(crate) fn slice(self, text: &str) -> &str {
        let lines = text.split_inclusive('\n');
        match self {
            Self::Head(n) => {
                let bytes: usize = lines.take(n).map(str::len).sum();
                &text[..bytes]
            }
            Self::Tail(n) => {
                let bytes: usize = lines.rev().take(n).map(str::len).sum();
                &text[text.len() - bytes..]
            }
        }
    }
}

/// Select a raw window only for full-mode reads with a line limit.
pub(crate) fn raw_window(mode: Mode, trunc: TruncationOptions) -> Option<RawWindow> {
    if mode != Mode::Full || trunc.token_budget.is_some() {
        return None;
    }
    trunc
        .max_lines
        .map(RawWindow::Head)
        .or_else(|| trunc.last_lines.map(RawWindow::Tail))
}

/// Whether a multi-file run owns the token budget and the cascade lines.
///
/// Only `file_process_options(.., true)` for `multi_options` in the file dispatcher
/// and its test twin set `batch`. Single-file and stdin options leave it false.
pub(crate) fn run_budget_applies(options: &ProcessOptions) -> bool {
    options.batch && options.trunc.token_budget.is_some()
}

/// Result of processing a file
#[derive(Debug)]
#[must_use]
pub(crate) struct ProcessResult {
    /// Transformed output
    pub(crate) output: String,
    /// Original token count (if computed)
    pub(crate) original_tokens: Option<usize>,
    /// Transformed token count (if computed)
    pub(crate) transformed_tokens: Option<usize>,
    /// Whether the output guardrail was triggered (compressed > raw)
    pub(crate) guardrail_triggered: bool,
    /// Which view the ADR-001 guard actually served — the analytics-facing
    /// reading of [`Self::guardrail_triggered`].
    ///
    /// `Some` only where a guard decision selected the final view. `None` for
    /// cache hits, `Mode::Full`, unknown-language passthrough and a fired default
    /// bound. Bounded reads have no delivered-cost verdict: their character
    /// selection can replace step A's guard decision.
    /// Recording `Transformed` on those would claim a measurement nobody took —
    /// and would rebuild, in a new column, the same confusion `parse_tier`
    /// already causes by being computed before the decision it appears to
    /// describe.
    pub(crate) served: Option<crate::output::Served>,
    /// Parse quality tier: "full", "degraded", or "passthrough".
    ///
    /// - "passthrough" — Mode::Full, no transformation applied
    /// - "degraded"    — tree-sitter reported syntax errors
    /// - "full"        — clean parse, no errors
    ///
    /// `None` for cache hits (tier was not recorded at write time).
    pub(crate) parse_tier: Option<&'static str>,
    /// Effective language used for transformation.
    ///
    /// Set in all three constructors (file, stdin, cache-hit) so the analytics
    /// layer can record the correct language without re-detecting from path.
    /// Priority mirrors the transform path: explicit_lang wins, else auto-detect.
    pub(crate) language: Option<Language>,
    /// Raw stdin buffer retained for background tokenization.
    ///
    /// Stdin cannot be read again. Keep the buffer if counts are not requested
    /// or a raw line window needs a separate count. File reads use `None`.
    pub(crate) stdin_raw: Option<String>,
    /// Whether the served view differs from raw file bytes.
    ///
    /// `true` when `SKIM_REWRITTEN_FROM` is set AND the transformed output
    /// is not byte-identical to the raw input.  Used by the transparency
    /// marker layer to emit a stderr notice on hook-rewritten file reads.
    /// Always `false` when the origin env var is absent (non-hook invocations).
    pub(crate) view_differs: bool,
    /// Served outcome when the default character bound changes or cuts the view.
    pub(crate) bound: Option<crate::output::BoundNotice>,
    /// The mode that `--tokens` served when it stepped down from the requested
    /// mode (#681). The view notice names this mode, so it names the view on
    /// stdout. `None` when the served mode is the requested mode.
    pub(crate) token_mode: Option<Mode>,
}

impl ProcessResult {
    /// The mode spelling for the view notice: the mode `--tokens` served, else
    /// `requested`, the mode the reader asked for.
    pub(crate) fn notice_mode<'a>(&self, requested: &'a str) -> &'a str {
        self.token_mode.map_or(requested, |mode| mode.name())
    }
}

/// Which view the ADR-001 guard served, from its own verdict.
///
/// `guardrail_triggered` already carries this fact and has since the guard
/// existed; it was simply never recorded, leaving the analytics corpus with no
/// way to tell a transform from a passthrough except by token identity.
///
/// `None` for [`Mode::Full`], where both guard call sites skip the decision
/// outright — there is no verdict, and a fabricated `Transformed` there would
/// be the same category of error as reading `parse_tier` as a selection.
fn served_from_guard(mode: Mode, guardrail_triggered: bool) -> Option<crate::output::Served> {
    if mode == Mode::Full {
        return None;
    }
    Some(if guardrail_triggered {
        crate::output::Served::Raw
    } else {
        crate::output::Served::Transformed
    })
}

/// Determine the parse quality tier from the mode, parse-error flag, and degraded flag.
///
/// - "passthrough" — Mode::Full; no transformation was applied
/// - "degraded" — tree-sitter reported syntax errors, OR a structural safety cap was exceeded and the output was degraded to raw passthrough
/// - "full" — clean parse, no syntax errors, and no cap-triggered degradation
pub(crate) fn parse_tier_from(mode: Mode, has_errors: bool, degraded: bool) -> &'static str {
    if mode == Mode::Full {
        "passthrough"
    } else if has_errors || degraded {
        "degraded"
    } else {
        "full"
    }
}

/// Apply line number annotations to `output` after the guardrail decision.
///
/// Priority for map selection (highest wins):
/// 1. `computed_map` when `Some` — either from the core transform or from a
///    post-guardrail truncation that returned the correct window start (PF-019 /
///    complexity-2: using `identity_line_map` after `--last-lines` truncation
///    labels tail lines as 1..N instead of their real source numbers).
/// 2. Identity map when `guardrail_triggered` — guardrail served raw with no
///    subsequent truncation, so output line N corresponds to source line N.
/// 3. Skip annotation — no map available (serde non-full modes, language
///    detection failure): restructured output has no source correspondence.
///
/// AC-11: Identity map is applied when guardrail emits unbounded raw source.
/// AC-15: Serde non-full modes skip line numbers (computed_map is None).
pub(crate) fn apply_line_numbers(
    output: String,
    line_numbers: bool,
    guardrail_triggered: bool,
    computed_map: Option<Vec<usize>>,
) -> String {
    if !line_numbers {
        return output;
    }
    // computed_map is checked first: it carries the correct source line numbers from
    // the core transform OR from the post-guardrail truncation helper, and takes
    // priority over the identity map that would otherwise be applied for the
    // guardrail path (the identity map is wrong after --last-lines truncation).
    if let Some(map) = computed_map {
        return crate::format::format_with_line_numbers(&output, &map);
    }
    if guardrail_triggered {
        // Guardrail served raw source; no subsequent truncation was applied (or
        // truncation produced no map). Identity map is correct: output line N = source line N.
        let map = crate::format::identity_line_map(&output);
        return crate::format::format_with_line_numbers(&output, &map);
    }
    // No line map available (serde non-full, language detection failure):
    // skip annotation — restructured output has no source correspondence.
    output
}

/// Report token statistics to stderr if token counts are available
pub(crate) fn report_token_stats(
    original_tokens: Option<usize>,
    transformed_tokens: Option<usize>,
    suffix: &str,
) {
    if let (Some(orig), Some(trans)) = (original_tokens, transformed_tokens) {
        let stats = tokens::TokenStats::new(orig, trans);
        let _ = crate::cmd::execution::write_line_to_stderr(&format!(
            "\n[skim] {}{suffix}",
            stats.format()
        ));
    }
}

/// Write a single-input result to stdout and optionally report token stats to stderr.
///
/// Used by both `process_stdin` and the single-file path in `main()`.
/// Multi-file paths use their own output logic in `process_files()`.
///
/// When the served view differs from raw bytes, emits a one-line stderr
/// transparency marker so agents can distinguish structured views from
/// byte-identical passthroughs (per ADR-005: agents learn about passthrough via
/// stderr hints, not guidance prose).
///
/// The marker is written BEFORE the stdout content. An agent harness that
/// joins both streams in write order and shows only the start of a large
/// output (Claude Code keeps the first 2 KB of a Bash output of about 30 KB or
/// more) then still shows the marker. Written last, it fell in the hidden
/// tail and the reader took a transformed view for the raw file. The notice
/// is fully known before the write, so the order costs nothing.
#[allow(clippy::disallowed_methods)] // Central result+stats emitter; BufWriter wraps the single stdout lock for coherent output
pub(crate) fn write_result_and_stats(
    result: &ProcessResult,
    show_stats: bool,
    mode_str: &str,
) -> anyhow::Result<()> {
    // B3 / ADR-011 class 1: emit lossy-view marker unconditionally when the
    // view differs from raw bytes, for any lossy read (direct or
    // hook-rewritten).  Not gated by `SKIM_DEBUG` — this is a loss-bearing
    // marker (class 1), not a no-loss fallback banner (class 2).
    //
    // Routed through `emitted_notice_cost` and written verbatim (the
    // terminator is part of the measured line). `record_file_analytics` calls
    // the same constructor with the same inputs, so the cost it stores is the
    // cost this line put on the wire rather than a second estimate of it.
    if let Some(notice) = single_file_notice(
        result.notice_mode(mode_str),
        result.view_differs,
        result.bound,
    ) {
        // Fallible on purpose: a closed stderr must not panic before the
        // view is written (the old order wrote the view first).
        let _ = write!(io::stderr().lock(), "{}", notice.line());
    }

    let stdout = io::stdout();
    let mut writer = BufWriter::new(stdout.lock());
    write!(writer, "{}", result.output)?;
    writer.flush()?;

    if show_stats {
        report_token_stats(result.original_tokens, result.transformed_tokens, "");
    }

    Ok(())
}

/// The lossy-view disclosure a single-input run emits, if any.
///
/// The single constructor for that line, shared by the site that PRINTS it
/// ([`write_result_and_stats`]) and the site that CHARGES it
/// (`main::record_file_analytics`). Both pass the same served bound outcome,
/// requested mode spelling and byte-difference flag. A bound outcome replaces
/// the legacy disclosure, never adds a second line. Without one, the legacy
/// constructor keeps its exact text and process-environment rules.
pub(crate) fn single_file_notice(
    mode_str: &str,
    view_differs: bool,
    bound: Option<crate::output::BoundNotice>,
) -> Option<crate::output::EmittedNotice> {
    if let Some(bound) = bound {
        return Some(crate::output::bounded_view_marker(bound));
    }
    crate::output::emitted_notice_cost(
        crate::output::rewrite_origin().as_deref(),
        mode_str,
        if view_differs { 1 } else { 0 },
        1,
        false,
    )
}

/// The lossy-view marker this invocation would print if the guard keeps the
/// compressed view — ignoring the differential rule.
///
/// This is the string [`write_result_and_stats`] will emit verbatim: same
/// origin, same mode spelling, same single-file `(1, 1)` counts. Building it
/// here rather than re-deriving a cost keeps the charge and the emission from
/// drifting apart — a stale per-mode cost table would be a silently wrong guard
/// verdict with no failing test and no visible diff (PF-027 genus).
///
/// `None` in two cases, both structural:
///
/// - **`Mode::Full`** — `process_file` / `process_stdin` skip the guard
///   entirely for full mode, so there is no decision for a disclosure to move.
/// - **Batch runs** — `multi.rs` emits ONE aggregate marker for the run (after
///   every file is processed and before stdout), so no single file's guard verdict adds a marker to the run. (A glob or
///   directory that matches exactly one file still pays for one marker while
///   being charged zero; that is the known edge of "aggregate", and it errs
///   toward compression rather than toward double-counting.)
///
/// # Built once, threaded down
///
/// Built once before the transform in [`process_file`] / [`process_stdin`].
/// The cache read key and cache write key share this value. The guard charge
/// shares it unless `--tokens` steps down: then [`charged_view_notice`] prices
/// the notice of the served view, whose length depends only on the key inputs.
/// The requested mode, character budget and this prospective notice size form
/// the pre-transform identity. A served bound outcome belongs in the entry
/// body only: it is not known when the read key is built.
fn view_notice_absolute(options: &ProcessOptions) -> Option<String> {
    view_notice_for_mode(options, options.mode)
}

/// The notice the guard of a file read is charged: the notice of the view it
/// serves, which is the line [`write_result_and_stats`] prints (#681).
///
/// `requested` is [`view_notice_absolute`]; it keys the cache. A `--tokens`
/// step-down serves `token_mode`, so the charge is that view's notice. Its
/// length depends only on the cache key inputs (the source, the requested
/// mode and the budget), so the read key and the write key still agree.
fn charged_view_notice(
    options: &ProcessOptions,
    token_mode: Option<Mode>,
    requested: Option<String>,
) -> Option<String> {
    match token_mode {
        Some(mode) => view_notice_for_mode(options, mode),
        None => requested,
    }
}

/// [`view_notice_absolute`] for the view of `mode`. A `--tokens` read can serve
/// another mode than it requested; its guard is charged the notice of the
/// served view, the line [`write_result_and_stats`] prints (#681).
fn view_notice_for_mode(options: &ProcessOptions, mode: Mode) -> Option<String> {
    // Ordered so the batch hot path returns before reading the environment.
    // Do not hoist `rewrite_origin` above this check: it scans `environ`, and
    // the <1s/100-files target depends on batch reads never paying for it.
    // A `full` request prints no notice. A `--tokens` raw line cut serves
    // `full` from another request, and that read prints the `full` notice.
    if options.batch || options.mode == Mode::Full {
        return None;
    }
    let origin = crate::output::rewrite_origin();
    // `Mode::name` is the canonical lowercase spelling — one match arm per
    // variant in rskim-core, shared by this marker, `main.rs`, `multi.rs` and
    // the analytics `mode` column, so no two of them can spell a mode
    // differently. A divergence here would move a guard verdict AND split the
    // cache key.
    crate::output::lossy_view_marker(origin.as_deref(), mode.name(), 1, 1)
}

/// The **differential** disclosure cost of the guard choosing the compressed
/// view over raw (ADR-001 amendment 2026-09-24):
///
/// ```text
/// overhead = cost(notice if Keep) - cost(notice if Passthrough)
/// ```
///
/// There is exactly one path on which the raw branch also prints a marker:
/// when a `--max-lines` / `--last-lines` bound is set and the raw text has more
/// lines than the bound, `enforce_line_bounds` truncates the raw text the
/// guardrail served, `view_differs` becomes true, and
/// [`write_result_and_stats`] prints a marker built from the same
/// `(origin, mode_str, 1, 1)` — byte-identical to the one the compressed branch
/// would print. Its differential cost is therefore zero and this function
/// returns `None`.
///
/// Charging the absolute cost there would double-count the disclosure and push
/// bounded reads toward raw on the strength of a notice both branches emit —
/// the defect tracked as #519. Expressing the rule as a differential makes that
/// resolution fall out of the definition instead of being a special case.
///
/// The predicate is exact, not an estimate: both truncators
/// (`simple_line_truncate`, `simple_last_line_truncate_with_start`) and the
/// unknown-language fallback [`passthrough_with_truncation`] are no-ops
/// precisely when `lines <= n`, and the text `enforce_line_bounds` receives on
/// the guardrail-triggered path IS `raw`.
///
/// `absolute` is the marker [`view_notice_absolute`] already built for this
/// read, borrowed rather than rebuilt: the differential is a filter over that
/// one value, not a second derivation of it.
fn prospective_view_notice<'a>(
    absolute: Option<&'a str>,
    trunc: &TruncationOptions,
    raw: &str,
) -> Option<&'a str> {
    let notice = absolute?;
    // `enforce_line_bounds` checks max_lines first, then last_lines.
    if let Some(n) = trunc.max_lines.or(trunc.last_lines)
        && raw.lines().count() > n
    {
        return None;
    }
    Some(notice)
}

/// Byte length of the prospective lossy-view marker, for the cache key.
///
/// The decision the cache stores now depends on the disclosure, and the
/// disclosure depends on [`crate::output::rewrite_origin`] and on batch-ness —
/// **neither of which is otherwise in the key**. Without this, `cat foo.d.ts`
/// (origin `cat`, 110-byte marker) and `skim foo.d.ts --mode=structure` (direct,
/// 76-byte marker) hash to the same key and serve each other's stdout whenever
/// that 34-byte difference straddles the guard's threshold.
///
/// The **absolute** length is used, not the differential: the bound-vs-raw
/// branch in [`prospective_view_notice`] is a pure function of `trunc` and the
/// source content, which are both in the key, so it
/// can never produce a collision. Using the absolute length can at worst split
/// one output across two keys — extra work, never wrong bytes.
///
/// This length describes the prospective legacy notice, not a bound outcome.
/// It covers origin, batch state and requested mode before the transform.
/// The separate character-budget key distinguishes default reads from typed
/// modes. A fired bound stores typed state, not notice text, so warm reads
/// rebuild the same disclosure through [`single_file_notice`].
///
/// Measures the marker [`view_notice_absolute`] already built for this read.
/// The read key, guard charge and write key share this exact value.
fn view_notice_cache_bytes(absolute: Option<&str>) -> usize {
    absolute.map_or(0, str::len)
}

/// The language a read of `path` uses: the `--language` override, then the
/// extension, then a shebang in `contents`. The transform, the cache read key
/// and the cache write key all take it from here, so a read with one language
/// never serves an entry that another language wrote (#668).
fn effective_language(path: &Path, contents: &str, options: &ProcessOptions) -> Option<Language> {
    options
        .explicit_lang
        .or_else(|| detect_language_from_path(path))
        .or_else(|| detect_language_from_shebang(contents))
}

/// Try to return a result from cache, handling token recount when needed.
///
/// Returns `Some(ProcessResult)` on cache hit, `None` on cache miss.
/// If stats are requested but the entry lacks token counts, count them from
/// the source text and the cached output.
///
/// `notice_bytes` is [`view_notice_cache_bytes`] of the marker the caller
/// built once for this read — the SAME number the cache write will use, which
/// is the whole point of passing it in rather than re-deriving it here.
fn try_cached_result(
    path: &Path,
    contents: &str,
    options: &ProcessOptions,
    notice_bytes: usize,
) -> Option<ProcessResult> {
    if !options.use_cache {
        return None;
    }

    let language = effective_language(path, contents, options);
    let hit = cache::read_cache(&cache::CacheKeyParams {
        path,
        source: contents,
        language,
        mode: options.mode,
        trunc: options.trunc,
        line_numbers: options.line_numbers,
        notice_bytes,
        symbol: None,
    })?;

    let needs_recount = hit.original_tokens.is_none() && options.show_stats;
    let (orig_tokens, trans_tokens) = if needs_recount {
        tokens::count_token_pair(contents, &hit.content)
    } else {
        (hit.original_tokens, hit.transformed_tokens)
    };
    // Use the stored comparison, made before Skim added line numbers.
    // Keep the fallback for entries that do not contain `view_differs`.
    let view_differs = hit.view_differs.unwrap_or_else(|| {
        if needs_recount || crate::output::rewrite_origin().is_some() {
            hit.content != contents
        } else {
            options.mode != Mode::Full
        }
    });

    // A stored outcome is not an authority for the output limit. Validate the
    // final cached bytes and rebuilt notice before a default read can serve them.
    if let Some(limit) = options.trunc.char_budget {
        let count =
            hit.content.chars().count() + notice_chars(options.mode, view_differs, hit.bound);
        if count >= limit || !crate::output::within_output_limit(count) {
            return None;
        }
    }

    Some(ProcessResult {
        output: hit.content,
        original_tokens: orig_tokens,
        transformed_tokens: trans_tokens,
        guardrail_triggered: false,
        // No guard ran on THIS invocation; the `false` above is a default, not
        // a verdict, and the cached bytes may well be the raw file the guard
        // elected at write time (the stored `view_differs` says which).
        served: None,
        parse_tier: None, // tier was not recorded at cache-write time
        language,
        stdin_raw: None,
        view_differs,
        bound: hit.bound,
        // The cold read stored the mode the token cascade served (#681).
        token_mode: hit
            .effective_mode
            .filter(|_| options.trunc.token_budget.is_some()),
    })
}

/// Read a file and validate it doesn't exceed the maximum input size.
///
/// Performs a pre-read metadata check to bail early before allocating memory,
/// which prevents a transient peak of `num_cpus × file_size` when this function
/// is called in parallel (e.g., via `into_par_iter` in the analytics recorder).
/// The read itself is bounded by [`read_capped`], because the metadata size is
/// only a hint: a FIFO or a device (a symlink to `/dev/zero`, say) reports no
/// size, and a regular file may grow between the stat and the read.
fn read_and_validate(path: &Path, user_read: bool) -> anyhow::Result<String> {
    let meta = fs::metadata(path).ok();
    // A fresh raw read is a remedy for a regular file, not a device or pipe.
    let hint = (user_read && meta.as_ref().is_some_and(fs::Metadata::is_file))
        .then(|| format!("; {}", crate::output::ELISION_HINT));
    let hint = hint.as_deref().unwrap_or_default();
    if let Some(meta) = meta
        && meta.len() > MAX_INPUT_SIZE as u64
    {
        anyhow::bail!(
            "File too large: {} bytes exceeds maximum of {} bytes ({}MB){hint}",
            meta.len(),
            MAX_INPUT_SIZE,
            MAX_INPUT_SIZE / 1024 / 1024
        );
    }
    read_capped(fs::File::open(path)?, MAX_INPUT_SIZE, hint)
}

/// Read UTF-8 text from `reader` and fail when it holds more than `limit` bytes.
///
/// Reads at most `limit + 1` bytes, so the memory use is bounded for a source
/// that never ends. The bytes are checked against the limit before they are
/// decoded, so a read cut inside a multi-byte character still reports the size.
fn read_capped(reader: impl Read, limit: usize, hint: &str) -> anyhow::Result<String> {
    let mut bytes = Vec::new();
    reader.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        anyhow::bail!(
            "File too large: {} bytes exceeds maximum of {} bytes ({}MB){hint}",
            bytes.len(),
            limit,
            limit / 1024 / 1024
        );
    }
    String::from_utf8(bytes).map_err(|_| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("stream did not contain valid UTF-8{hint}"),
        )
        .into()
    })
}

/// Transform file contents, trying auto-detection first and falling back to
/// `explicit_lang` when provided.
///
/// Output tuple of [`run_transform`]:
/// `(transformed_output, mode_used, has_errors, source_line_map, degraded)`.
type RunTransformOutput = (String, Mode, bool, Option<Vec<usize>>, bool);

/// Returns `(transformed_output, mode_used, has_errors, source_line_map, degraded)` where:
/// - `has_errors` reflects whether the parser encountered syntax errors
/// - `source_line_map` is `Some(map)` when `options.line_numbers` is true and the
///   transform produced a meaningful source line map; `None` otherwise
/// - `degraded` is `true` when a structural safety cap was exceeded and the output
///   was degraded to raw passthrough
///
/// For cascade paths (token_budget is set) `has_errors` is always `false` and
/// line numbers are applied after mode selection.
fn run_transform(
    contents: &str,
    path: &Path,
    options: &ProcessOptions,
) -> anyhow::Result<RunTransformOutput> {
    let explicit_lang = options.explicit_lang;
    // Non-line-number transform closure (used for cascade mode selection)
    let transform_file = |config: &TransformConfig| -> anyhow::Result<Option<String>> {
        // Try auto-detection first; fall back to an explicit language, then to a
        // shebang-sniffed language. The shebang fallback keeps this closure in
        // step with the language resolution used for the cascade budget below,
        // so an extensionless script with a `#!` line transforms here instead of
        // failing with UnsupportedLanguage (ADR-002).
        let auto_result = transform_auto_with_config(contents, path, config);
        if let Ok(output) = auto_result {
            return Ok(Some(output));
        }
        let fallback_lang = explicit_lang.or_else(|| detect_language_from_shebang(contents));
        let Some(language) = fallback_lang else {
            return Err(auto_result.unwrap_err().into());
        };
        // A path with `..` has no detected language, so a `.tsx` file can
        // reach this fallback: keep its path for the grammar.
        let (text, ..) = transform_lines(contents, language, Some(path), config)?;
        Ok(Some(text))
    };

    match options.trunc.token_budget {
        Some(budget) => {
            // Resolve the language for cascade budget math: explicit override,
            // then extension, then a shebang sniff of the first line. Mirrors the
            // None branch so extensionless shebang scripts (e.g. `#!/bin/bash`)
            // behave consistently with and without a token budget (ADR-002).
            let language = explicit_lang
                .or_else(|| detect_language_from_path(path))
                .or_else(|| detect_language_from_shebang(contents));

            let Some(language) = language else {
                // No language detectable (unknown extension, no shebang match) —
                // degrade to a lossless raw passthrough (ADR-002) instead of
                // erroring with UnsupportedLanguage. Matches the None-branch
                // degrade; the SKIM_DEBUG notice is emitted by process_file once
                // this returns.
                //
                // Honour the token budget (ADR-016: a bound the tool can exceed is
                // not a bound). No tree-sitter grammar is available so mode
                // escalation is impossible, but line-level truncation to fit the
                // budget is both possible and correct. ADR-017: the text is raw at
                // this point, so line counts are in source space.
                // Step 1: apply explicit max-lines / last-lines bounds.
                let bounded = passthrough_with_truncation(
                    contents,
                    None,
                    options.trunc.max_lines,
                    options.trunc.last_lines,
                );
                // Step 2: if the bounded output still exceeds the token budget,
                // shrink further. Binary search over head-truncation (max-lines)
                // since no grammar is available for semantic truncation. Explicit
                // iteration ceiling ≤ 64 satisfies CLAUDE.md "every loop has an
                // explicit bound" (log2(N)+1 ≤ 64 for any realistic file size).
                let final_output = match tokens::count_tokens(&bounded) {
                    Ok(tok) if tok <= budget => bounded,
                    _ => raw_line_cut(contents, None, 1, |candidate| {
                        tokens::count_tokens(candidate)
                            .map(|c| c <= budget)
                            .unwrap_or(false)
                    }),
                };
                // A raw line cut: the served view is `full` (#681).
                return Ok((final_output, Mode::Full, false, None, true)); // degraded=true
            };

            // AC-10: Token counting for mode selection does NOT include line number annotations.
            // Run cascade WITHOUT line_numbers to select the best mode.
            let source_line_count = cut_source_total(contents);
            let (output, mode) = cascade::cascade_for_token_budget(
                options.mode,
                &options.trunc,
                budget,
                language,
                source_line_count,
                if run_budget_applies(options) {
                    cascade::CascadeLines::Quiet
                } else {
                    cascade::CascadeLines::Print
                },
                cascade::InputViews {
                    transform: transform_file,
                    // Count with the language that `transform_file` uses.
                    kept: || {
                        let view_language = detect_language_from_path(path)
                            .or(explicit_lang)
                            .or_else(|| detect_language_from_shebang(contents))?;
                        rskim_core::kept_declarations(contents, view_language, path)
                    },
                },
            )?;

            // Re-run for source coordinates, but keep the cascade's token cut.
            let line_map = if options.line_numbers {
                let config = cascade::build_config_with_opts(mode, &options.trunc, true);
                let (rerun_output, _has_errors, map, _degraded) =
                    transform_lines(contents, language, Some(path), &config)?;
                map.map(|map| cut_line_map(&output, &rerun_output, &map))
            } else {
                None
            };
            Ok((output, mode, false, line_map, false)) // cascade path: degraded signal N/A
        }
        None => {
            let language = explicit_lang.or_else(|| detect_language_from_path(path));

            // Use transform_with_line_map when we can identify the language
            if let Some(lang) = language {
                let config = cascade::build_config_with_opts(
                    options.mode,
                    &options.trunc,
                    options.line_numbers || options.trunc.char_budget.is_some(),
                );
                let (output, has_errors, line_map, degraded) =
                    transform_lines(contents, lang, Some(path), &config)?;
                Ok((output, options.mode, has_errors, line_map, degraded))
            } else {
                // Language detection failed from extension — try shebang.
                let shebang_lang = detect_language_from_shebang(contents);

                if let Some(lang) = shebang_lang {
                    let config = cascade::build_config_with_opts(
                        options.mode,
                        &options.trunc,
                        options.line_numbers || options.trunc.char_budget.is_some(),
                    );
                    let (output, has_errors, line_map, degraded) =
                        transform_with_line_map(contents, lang, &config)?;
                    return Ok((output, options.mode, has_errors, line_map, degraded));
                }

                // No language detectable — degrade to lossless passthrough (ADR-002).
                // The SKIM_DEBUG notice is emitted by process_file after run_transform
                // returns, not here, to avoid duplicate notices when called from
                // process_file (which also checks degraded and emits one notice).
                let output = passthrough_with_truncation(
                    contents,
                    None,
                    options.trunc.max_lines,
                    options.trunc.last_lines,
                );
                Ok((output, options.mode, false, None, true)) // degraded=true
            }
        }
    }
}

/// Transform `contents` as `language`, and return the tuple of
/// [`transform_with_line_map`].
///
/// A file path also picks the grammar: a `.tsx` file parses with the TSX
/// grammar, so JSX does not hide the declarations after it. `language` stays
/// the language of the transform, so `--language javascript` keeps the
/// JavaScript grammar. Stdin without `--filename` passes `None` and keeps the
/// grammar of `language`.
fn transform_lines(
    contents: &str,
    language: Language,
    path: Option<&Path>,
    config: &TransformConfig,
) -> rskim_core::Result<(String, bool, Option<Vec<usize>>, bool)> {
    match path {
        Some(path) => transform_with_line_map_for_path(contents, language, path, config),
        None => transform_with_line_map(contents, language, config),
    }
}

/// Try to detect a language from a shebang (`#!`) on the first line of `text`.
///
/// Returns `None` when the first line is absent or not a recognised shebang.
/// Centralises the repeated `text.lines().next().and_then(Language::from_shebang)`
/// pattern used across the processing pipeline.
fn detect_language_from_shebang(text: &str) -> Option<Language> {
    text.lines().next().and_then(Language::from_shebang)
}

/// Keep source entries only for the common line prefix. A cut marker has no entry.
pub(crate) fn cut_line_map(cut: &str, full: &str, full_map: &[usize]) -> Vec<usize> {
    cut.lines()
        .zip(full.lines())
        .zip(full_map)
        .take_while(|((cut_line, full_line), _)| cut_line == full_line)
        .map(|(_, &source_line)| source_line)
        .collect()
}

/// Split text after LF, CRLF or lone CR. Keep each terminator with its segment.
/// The ASCII delimiters are UTF-8 boundaries. A final terminator adds no segment.
pub(crate) fn line_segments(mut text: &str) -> impl Iterator<Item = &str> {
    std::iter::from_fn(move || {
        if text.is_empty() {
            return None;
        }
        let bytes = text.as_bytes();
        let end = memchr::memchr2(b'\n', b'\r', bytes).map_or(bytes.len(), |i| {
            i + 1 + usize::from(bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n'))
        });
        let (segment, rest) = text.split_at(end);
        text = rest;
        Some(segment)
    })
}

pub(crate) fn has_lone_cr(text: &str) -> bool {
    line_segments(text).any(|segment| segment.ends_with('\r'))
}

/// Keep source totals only when the source uses LF-based coordinates.
/// With lone CR, the parser's line indices cannot count the source segments.
fn cut_source_total(text: &str) -> Option<usize> {
    line_segments(text).try_fold(0, |count, segment| {
        (!segment.ends_with('\r')).then_some(count + 1)
    })
}

/// Number retained raw segments without changing their terminators.
/// Leave the final LF-terminated marker unnumbered.
fn number_raw_segment_cut(cut: &str) -> String {
    use std::fmt::Write;

    let mut numbered = String::with_capacity(cut.len());
    let mut segments = line_segments(cut).peekable();
    for i in 1..=cut.len() {
        let Some(segment) = segments.next() else {
            break;
        };
        if segments.peek().is_some() {
            let _ = write!(numbered, "{i}\t");
        }
        numbered.push_str(segment);
    }
    numbered
}

/// Cut raw text on whole segments for measured budgets, not for head or tail.
/// A floor of one keeps the token path's one-content-line carve-out.
pub(crate) fn raw_line_cut(
    text: &str,
    language: Option<Language>,
    min_lines: usize,
    fits: impl FnMut(&str) -> bool,
) -> String {
    raw_line_cut_of(text, language, None, min_lines, fits)
}

/// [`raw_line_cut`] for the first lines of a longer text. The marker counts from
/// `total`, the lines of the longer text.
pub(crate) fn raw_line_cut_of(
    text: &str,
    language: Option<Language>,
    total: Option<usize>,
    min_lines: usize,
    mut fits: impl FnMut(&str) -> bool,
) -> String {
    assert!(min_lines <= 1, "raw line-cut floor must be zero or one");
    let mut lo = min_lines;
    let mut hi = line_segments(text).count();
    let total = total.map_or(hi, |total| total.max(hi));
    for _ in 0..64 {
        if lo >= hi {
            break;
        }
        let mid = lo + (hi - lo).div_ceil(2);
        let candidate = raw_cut_candidate(text, language, total, mid);
        if fits(&candidate) {
            lo = mid;
        } else {
            hi = mid.saturating_sub(1);
        }
    }
    raw_cut_candidate(text, language, total, lo)
}

/// Probe a count of retained segments. The fit check prices the marker separately.
fn raw_cut_candidate(text: &str, language: Option<Language>, total: usize, kept: usize) -> String {
    if kept >= total {
        return text.to_owned();
    }
    let end = line_segments(text).take(kept).map(str::len).sum();
    let marker = elision_marker_line(
        language,
        total - kept,
        ElidedSide::Truncated,
        Some(ELISION_HINT),
    );
    format!("{}{marker}\n", &text[..end])
}

/// Apply optional line-count truncation to a raw view for the unknown-language path.
///
/// Only called when language detection failed (ADR-002 lossless passthrough) and
/// no tree-sitter grammar is available. Known-language paths delegate to
/// `enforce_line_bounds` which calls `rskim-core`'s `simple_line_truncate` /
/// `simple_last_line_truncate_with_start` for literal-aware, ADR-016-compliant
/// arithmetic (PF-033: one spelling of the bound, in one place).
///
/// Markers are built by [`elision_marker_line`] so the head form
/// (`… N lines truncated`) and the tail form (`… N lines above`) are spelled
/// exactly as rskim-core spells them: the `#` prefix (language=None), exact
/// omission counts in **source** space (ADR-017; text is raw, so source == output
/// space), and the `SKIM_PASSTHROUGH=1` remedy clause (ADR-011 class 1).
///
/// ADR-016 N=1 carve-out: when N=1, emit 1 content line + 1 marker (2 lines)
/// because spending the only slot on the marker returns a view with no code.
fn passthrough_with_truncation(
    text: &str,
    language: Option<Language>,
    max_lines: Option<usize>,
    last_lines: Option<usize>,
) -> String {
    if let Some(n) = max_lines {
        // Count before allocating: the no-op case (text already within budget)
        // is the common one on the hot path. A plain count avoids building the
        // Vec when the early return fires (performance-2 / CLAUDE.md MUST).
        // Use LF boundaries as head and tail do. Preserve the original bytes,
        // including CRLF and any lone CR within an LF-delimited segment.
        let total = text.split_inclusive('\n').count();
        if total <= n {
            return text.to_string();
        }
        // ADR-016: reserve 1 slot for the marker so --max-lines N ≡ head -N
        // (at most N total lines). N=1 is the documented exception: emit 1
        // content line + 1 marker (2 lines) rather than a bare marker with no
        // code content (ADR-016 N=1 carve-out).
        let keep = if n > 1 { n - 1 } else { n };
        let omitted = total - keep; // source-space count (text is raw; ADR-017)
        let segs: Vec<&str> = text.split_inclusive('\n').collect();
        let marker =
            elision_marker_line(language, omitted, ElidedSide::Truncated, Some(ELISION_HINT));
        // Retained segments already carry their terminators; segs[keep-1] is
        // not the last segment (total > n), so it is guaranteed to end with \n.
        let mut out: String = segs[..keep].concat();
        out.push_str(&marker);
        out.push('\n');
        out
    } else if let Some(n) = last_lines {
        let total = text.split_inclusive('\n').count();
        if total <= n {
            return text.to_string();
        }
        // ADR-016 N=1 carve-out: same as the head path.
        let keep = if n > 1 { n - 1 } else { n };
        let omitted = total - keep; // source-space count (ADR-017)
        let segs: Vec<&str> = text.split_inclusive('\n').collect();
        let marker = elision_marker_line(language, omitted, ElidedSide::Above, Some(ELISION_HINT));
        // Tail segments carry their original terminators (including \r\n).
        let tail_start = segs.len().saturating_sub(keep);
        let mut out = marker;
        if keep > 0 {
            out.push('\n');
            out.push_str(&segs[tail_start..].concat());
        }
        out
    } else {
        text.to_string()
    }
}

/// Enforce `--max-lines` / `--last-lines` bounds on the guardrail-served raw text.
///
/// Only called when `guardrail_triggered=true`: the guardrail returned raw
/// `contents` because the compressed view was larger, and the raw content still
/// must honour the line bound.  For the non-guardrail path (compressed view
/// selected), the core transform already applied the bound correctly, so no
/// outer enforcement is needed (PF-033: enforcing the same bound at two layers
/// is not idempotent when the inner layer emits synthetic marker lines).
///
/// Returns `(bounded_text, Some(line_map))` when truncation fired and the map
/// is usable for `-n` annotation, or `(text, None)` when the text fits within
/// the budget or when the language is unknown (no literal-aware grammar).
///
/// For `Some(language)`, delegates entirely to `rskim-core`'s
/// `simple_line_truncate` / `simple_last_line_truncate_with_start` so the
/// ADR-016 N=1 carve-out, source-space elision count (ADR-017), and the #511
/// literal-aware pull-back are inherited without re-implementing them.
///
/// For `None` language, falls back to `passthrough_with_truncation` (fixed
/// N=1 arithmetic, no literal-awareness — no grammar is available).
fn enforce_line_bounds(
    text: &str,
    language: Option<Language>,
    trunc: &crate::cascade::TruncationOptions,
    source_text: &str,
) -> (String, Option<Vec<usize>>) {
    if let Some(n) = trunc.max_lines {
        match language {
            Some(lang) => {
                // Delegate to core: literal-aware, ADR-016 N=1 carve-out,
                // source-space elision count (PF-033 / ADR-017).
                let source_count = source_text.lines().count();
                match simple_line_truncate(text, lang, n, Some(ELISION_HINT), Some(source_count)) {
                    Ok(truncated) => {
                        // Build a source-space line map by matching truncated lines
                        // back to the source — marker lines get 0 (no annotation).
                        let map = build_annotation_map_by_matching(source_text, &truncated);
                        (truncated, Some(map))
                    }
                    Err(_) => (text.to_string(), None),
                }
            }
            None => (passthrough_with_truncation(text, None, Some(n), None), None),
        }
    } else if let Some(n) = trunc.last_lines {
        match language {
            Some(lang) => {
                let source_count = source_text.lines().count();
                match simple_last_line_truncate_with_start(
                    text,
                    lang,
                    n,
                    Some(ELISION_HINT),
                    Some(source_count),
                ) {
                    Ok((truncated, start)) => {
                        // PF-019 / complexity-2: `start` comes from the truncator
                        // (the single authority on where the window begins after
                        // any #511 forward-move). Recomputing here would drift.
                        let n_content = truncated.lines().count().saturating_sub(1);
                        let mut map = Vec::with_capacity(1 + n_content);
                        map.push(0usize); // marker line — no annotation
                        for i in 0..n_content {
                            map.push(start + 1 + i); // 1-indexed source lines
                        }
                        (truncated, Some(map))
                    }
                    Err(_) => (text.to_string(), None),
                }
            }
            None => (passthrough_with_truncation(text, None, None, Some(n)), None),
        }
    } else {
        (text.to_string(), None)
    }
}

/// Build a source-space line map by matching `truncated` lines to `source` lines.
///
/// Content lines are verbatim source lines matched monotonically in order.
/// Marker lines (not present in source) receive source position 0, which
/// suppresses `-n` annotation per the `format_with_line_numbers` contract.
fn build_annotation_map_by_matching(source: &str, truncated: &str) -> Vec<usize> {
    let source_lines: Vec<&str> = source.lines().collect();
    let mut src_pos = 0usize;
    truncated
        .lines()
        .map(|line| {
            for (off, &sl) in source_lines[src_pos..].iter().enumerate() {
                if sl == line {
                    let num = src_pos + off + 1; // 1-indexed
                    src_pos += off + 1;
                    return num;
                }
            }
            0usize // marker or unmatched line
        })
        .collect()
}

/// Final single-input view. Bounded reads have no delivered-cost guard verdict;
/// their analytics rows retain the requested mode, but `served` stays absent.
struct DefaultView {
    parse_tier: Option<&'static str>,
    output: String,
    guardrail_triggered: bool,
    served: Option<crate::output::Served>,
    view_differs: bool,
    bound: Option<crate::output::BoundNotice>,
}

fn notice_chars(mode: Mode, differs: bool, bound: Option<crate::output::BoundNotice>) -> usize {
    single_file_notice(mode.name(), differs, bound)
        .map_or(0, |notice| notice.line().chars().count())
}

fn annotated_chars(text: &str, options: &ProcessOptions, map: Option<&[usize]>) -> usize {
    if options.line_numbers
        && let Some(map) = map
    {
        return crate::format::format_with_line_numbers(text, map)
            .chars()
            .count();
    }
    text.chars().count()
}

/// End a transformed view that is not empty with one newline, so the next
/// file, the next run or a later stderr line starts on its own line (#646,
/// #661). An empty view stays empty. A raw fallback keeps the source bytes
/// and does not use this rule. A `--mode=full` read skips the guard and so
/// this rule, also when `--tokens` steps it down to another view. The
/// `--tokens` fit checks count the added newline (`cascade::count_served_tokens`).
/// Returns whether a newline was added.
fn terminate_view(text: &mut String) -> bool {
    let adds_newline = !text.is_empty() && !text.ends_with('\n');
    if adds_newline {
        text.push('\n');
    }
    adds_newline
}

/// The one guard call for every transformed view: terminate it, then let the
/// ADR-001 guard choose between it and `raw`. The guard trims both bodies
/// before it measures them, so the added newline goes into the charged
/// differential cost, and a byte tie still selects raw.
fn guard_terminated_view(
    raw: String,
    mut text: String,
    charged: Option<&str>,
) -> anyhow::Result<crate::output::guardrail::GuardrailOutcome> {
    let charged_with_newline =
        terminate_view(&mut text).then(|| format!("\n{}", charged.unwrap_or_default()));
    crate::output::guardrail::apply_to_stderr_with_notice(
        raw,
        text,
        charged_with_newline.as_deref().or(charged),
    )
}

/// Release-shaped final check. A bad assembly fails closed without a panic.
fn enforce_default_assembly(
    mut output: String,
    raw: &str,
    language: Option<Language>,
    bound: &mut crate::output::BoundNotice,
    limit: usize,
) -> String {
    terminate_view(&mut output);
    let count = output.chars().count() + notice_chars(bound.mode, true, Some(*bound));
    let output = if count >= limit || !crate::output::within_output_limit(count) {
        bound.cut = true;
        format!(
            "{}\n",
            elision_marker_line(
                language,
                line_segments(raw).count(),
                ElidedSide::Truncated,
                Some(ELISION_HINT)
            )
        )
    } else {
        output
    };
    debug_assert!(output.chars().count() + notice_chars(bound.mode, true, Some(*bound)) < limit);
    output
}

/// Keep today's guard and notice below the limit. Above it, bypass the guard:
/// raw may fit, else the character-bound walk selects or cuts a view. Step-down
/// can remove whole declaration kinds. No token measurement occurs after step A.
/// `path` picks the grammar of each step-down view, as in [`transform_lines`].
fn default_view(
    raw: &str,
    language: Option<Language>,
    path: Option<&Path>,
    options: &ProcessOptions,
    initial: cascade::CharBudgetRung,
    shape: crate::output::BoundShape,
) -> anyhow::Result<DefaultView> {
    let limit = options
        .trunc
        .char_budget
        .unwrap_or(crate::output::MAX_STDOUT_CHARS);
    let cascade::CharBudgetRung {
        text,
        line_map,
        has_errors,
        degraded,
    } = initial;
    let view_notice = view_notice_absolute(options);
    // The bound path below does not consult the guard again.
    let charged = prospective_view_notice(view_notice.as_deref(), &options.trunc, raw);
    let outcome = guard_terminated_view(raw.to_owned(), text, charged)?;
    let triggered = outcome.was_triggered();
    let text = outcome.into_output();
    let raw_map = options
        .line_numbers
        .then(|| crate::format::identity_line_map(raw));
    let map = if triggered {
        raw_map.as_deref()
    } else {
        line_map.as_deref()
    };
    let differs = text != raw;
    let default_view_chars =
        annotated_chars(&text, options, map) + notice_chars(options.mode, differs, None);
    if default_view_chars < limit {
        return Ok(DefaultView {
            parse_tier: Some(parse_tier_from(options.mode, has_errors, degraded)),
            output: apply_line_numbers(
                text,
                options.line_numbers,
                triggered,
                if triggered { raw_map } else { line_map },
            ),
            guardrail_triggered: triggered,
            served: served_from_guard(options.mode, triggered),
            view_differs: differs,
            bound: None,
        });
    }
    if annotated_chars(raw, options, raw_map.as_deref()) < limit {
        return Ok(DefaultView {
            parse_tier: Some("passthrough"),
            output: apply_line_numbers(raw.to_owned(), options.line_numbers, false, raw_map),
            guardrail_triggered: true,
            served: None,
            view_differs: false,
            bound: None,
        });
    }
    let make_bound = |mode, cut| crate::output::BoundNotice {
        mode,
        default_view_chars,
        cut,
        shape,
    };
    let mut initial = (!triggered).then_some(cascade::CharBudgetRung {
        text,
        line_map,
        has_errors,
        degraded,
    });
    let selection = if let Some(language) = language.filter(|_| !degraded) {
        cascade::select_for_char_budget(
            &options.trunc,
            language,
            |config| {
                if config.mode == options.mode
                    && let Some(rung) = initial.take()
                {
                    return Ok(Some(rung));
                }
                // Always retain source coordinates for an exact cut count, even
                // when the caller did not request displayed line numbers.
                let mut config = config.clone();
                config.line_numbers = true;
                let (text, has_errors, line_map, degraded) =
                    transform_lines(raw, language, path, &config)?;
                Ok(Some(cascade::CharBudgetRung {
                    text,
                    line_map,
                    has_errors,
                    degraded,
                }))
            },
            |mode, rung| {
                annotated_chars(&rung.text, options, rung.line_map.as_deref())
                    + usize::from(!rung.text.ends_with('\n'))
                    + notice_chars(mode, true, Some(make_bound(mode, false)))
            },
            || {
                let path = path.unwrap_or_else(|| Path::new(""));
                rskim_core::kept_declarations(raw, language, path)
            },
        )?
    } else {
        cascade::RungWalk::NoOutput
    };
    let (rung, mut bound) = match selection {
        cascade::RungWalk::Fits { mode, rung } => (rung, make_bound(mode, false)),
        cascade::RungWalk::NoneFits { mode, mut rung } => {
            let bound = make_bound(mode, true);
            // The raw cutter measures the final LF. For all other cuts reserve
            // it here, whether the core keeps it or assembly adds it.
            let trailing = usize::from(!has_lone_cr(&rung.text));
            let budget = limit.saturating_sub(1 + trailing + notice_chars(mode, true, Some(bound)));
            if has_lone_cr(&rung.text) {
                // A verbatim span can retain CR. The LF-based core cutter and
                // source map cannot address its segments. Keep the view bytes.
                rung.text = raw_line_cut(&rung.text, language, 0, |text| {
                    text.chars().count() <= budget
                });
                rung.line_map = None;
            } else {
                let prefix_width = if options.line_numbers && rung.line_map.is_some() {
                    line_segments(raw).count().max(1).ilog10() as usize + 2
                } else {
                    0
                };
                // The core map indexes LF rows. With lone CR in the source,
                // both the cut and omission count use the view's coordinates.
                let count_source = match (rung.line_map.as_deref(), cut_source_total(raw)) {
                    (Some(map), Some(source_total)) if map.len() >= rung.text.lines().count() => {
                        rskim_core::TruncationCountSource::LineMap { map, source_total }
                    }
                    _ => rskim_core::TruncationCountSource::ViewLines,
                };
                let cut = rskim_core::truncate_with_count_source(
                    &rung.text,
                    language.unwrap_or(Language::Rust),
                    budget,
                    |text| text.chars().count() + line_segments(text).count() * prefix_width,
                    None,
                    Some(ELISION_HINT),
                    count_source,
                )?;
                rung.line_map = rung
                    .line_map
                    .map(|map| cut_line_map(&cut, &rung.text, &map));
                rung.text = cut;
            }
            (rung, bound)
        }
        cascade::RungWalk::AllEmpty | cascade::RungWalk::NoOutput => {
            let bound = make_bound(Mode::Full, true);
            let budget = limit.saturating_sub(1 + notice_chars(Mode::Full, true, Some(bound)));
            let prefix_width = if options.line_numbers {
                line_segments(raw).count().max(1).ilog10() as usize + 2
            } else {
                0
            };
            let cut = raw_line_cut(raw, language, 0, |text| {
                text.chars().count() + line_segments(text).count() * prefix_width <= budget
            });
            let (cut, line_map) = if options.line_numbers && has_lone_cr(raw) {
                (number_raw_segment_cut(&cut), None)
            } else {
                let map = raw_map.map(|map| cut_line_map(&cut, raw, &map));
                (cut, map)
            };
            (
                cascade::CharBudgetRung {
                    text: cut,
                    line_map,
                    has_errors,
                    degraded,
                },
                bound,
            )
        }
    };
    let parse_tier = Some(parse_tier_from(bound.mode, rung.has_errors, rung.degraded));
    let output = apply_line_numbers(rung.text, options.line_numbers, false, rung.line_map);
    let output = enforce_default_assembly(output, raw, language, &mut bound, limit);
    let view_differs = output != raw;
    Ok(DefaultView {
        parse_tier,
        output,
        guardrail_triggered: false,
        served: None,
        view_differs,
        bound: Some(bound),
    })
}

/// Build an unknown-language stdin result after the caller rules out a bad
/// filename hint. Apply the selected bounds to raw text.
fn stdin_passthrough_result(
    buffer: String,
    options: &ProcessOptions,
) -> anyhow::Result<ProcessResult> {
    crate::debug_log!(
        "[skim] notice: unknown language for stdin — degraded to lossless passthrough. \
         Use --language to specify, or SKIM_PASSTHROUGH=1 to bypass."
    );
    // Unknown-language stdin has no line annotation or notice below the limit.
    // Keep that legacy path intact; only an over-limit raw view needs the bound.
    let needs_bound = options
        .trunc
        .char_budget
        .is_some_and(|limit| buffer.chars().count() >= limit);
    let (output, bound, view_differs) = if needs_bound {
        let view = default_view(
            &buffer,
            None,
            None,
            options,
            cascade::CharBudgetRung {
                text: buffer.clone(),
                line_map: None,
                has_errors: false,
                degraded: true,
            },
            crate::output::BoundShape::Stdin,
        )?;
        (view.output, view.bound, view.view_differs)
    } else {
        (
            passthrough_with_truncation(
                &buffer,
                None,
                options.trunc.max_lines,
                options.trunc.last_lines,
            ),
            None,
            false,
        )
    };
    let stdin_raw = (!options.show_stats || raw_window(options.mode, options.trunc).is_some())
        .then_some(buffer);
    Ok(ProcessResult {
        output,
        original_tokens: None,
        transformed_tokens: None,
        guardrail_triggered: false,
        // ADR-002 degrade returns before the guard: no decision was taken.
        served: None,
        parse_tier: Some("passthrough"),
        language: None,
        stdin_raw,
        view_differs,
        bound,
        token_mode: None,
    })
}

/// Process stdin input and return transformed content with optional token statistics.
///
/// Reads from stdin with a size limit, resolves the language from `--language` or
/// `--filename`, transforms the source (with optional token-budget cascade), and
/// computes token stats when `show_stats` is enabled.
pub(crate) fn process_stdin(
    options: ProcessOptions,
    filename_hint: Option<&str>,
) -> anyhow::Result<ProcessResult> {
    let mut buffer = String::with_capacity(64 * 1024);
    let bytes_read = io::stdin()
        .take(MAX_INPUT_SIZE as u64 + 1)
        .read_to_string(&mut buffer)?;

    if bytes_read > MAX_INPUT_SIZE {
        anyhow::bail!(
            "Input too large: {} bytes exceeds maximum of {} bytes ({}MB)",
            bytes_read,
            MAX_INPUT_SIZE,
            MAX_INPUT_SIZE / 1024 / 1024
        );
    }

    // The `--filename` hint also picks the grammar, as a file path does.
    let hint_path = filename_hint.map(Path::new);
    let filename_lang = hint_path.and_then(Language::from_path);

    // Shebang detection: if no language from explicit flag or filename extension,
    // sniff the first line of the stdin buffer.
    let shebang_lang = if options.explicit_lang.is_none() && filename_lang.is_none() {
        detect_language_from_shebang(&buffer)
    } else {
        None
    };

    let language_or_none = options.explicit_lang.or(filename_lang).or(shebang_lang);

    // ADR-002: when no language is detectable for plain stdin (no --language,
    // no --filename, no shebang), degrade to a lossless passthrough rather than
    // erroring — consistent with the file path behaviour in run_transform.
    // --filename with an unrecognised extension is still an error unless a shebang
    // in the stdin content provides a recognised language override: the user gave
    // an explicit hint that skim cannot honour without a shebang fallback.
    let Some(language) = language_or_none else {
        if let Some(fname) = filename_hint {
            // Explicit --filename with unknown extension → hard error (exit 3).
            // Returning SkimError::UnsupportedLanguage lets the exit-code map in
            // main.rs produce exit 3, consistent with the file-path code path
            // (transform_auto_with_config also returns UnsupportedLanguage for
            // unknown extensions). Avoids a hand-maintained extension list that
            // drifts from Language::from_extension (the source of truth).
            return Err(
                rskim_core::SkimError::UnsupportedLanguage(Path::new(fname).to_path_buf()).into(),
            );
        }
        // No --filename, no --language, no shebang — degrade to lossless passthrough.
        return stdin_passthrough_result(buffer, &options);
    };

    let (transformed, stdin_has_errors, stdin_line_map, stdin_degraded, stdin_mode) =
        match options.trunc.token_budget {
            Some(budget) => {
                // AC-10: Cascade mode selection without line numbers, then re-run with line numbers.
                let source_line_count = cut_source_total(&buffer);
                let (output, mode) = cascade::cascade_for_token_budget(
                    options.mode,
                    &options.trunc,
                    budget,
                    language,
                    source_line_count,
                    cascade::CascadeLines::Print,
                    cascade::InputViews {
                        // Not the auto-detecting transform: it would ignore --language.
                        transform: |config: &rskim_core::TransformConfig| {
                            let (text, ..) = transform_lines(&buffer, language, hint_path, config)?;
                            Ok(Some(text))
                        },
                        kept: || {
                            let path = hint_path.unwrap_or_else(|| Path::new(""));
                            rskim_core::kept_declarations(&buffer, language, path)
                        },
                    },
                )?;
                // Re-run for source coordinates, but keep the cascade's token cut.
                let line_map = if options.line_numbers {
                    let config = cascade::build_config_with_opts(mode, &options.trunc, true);
                    let (rerun, _errs, map, _degraded) =
                        transform_lines(&buffer, language, hint_path, &config)?;
                    map.map(|map| cut_line_map(&output, &rerun, &map))
                } else {
                    None
                };
                (output, false, line_map, false, mode) // cascade path: degraded signal N/A
            }
            None => {
                let config = cascade::build_config_with_opts(
                    options.mode,
                    &options.trunc,
                    options.line_numbers || options.trunc.char_budget.is_some(),
                );
                let (output, has_errors, line_map, degraded) =
                    transform_lines(&buffer, language, hint_path, &config)?;
                (output, has_errors, line_map, degraded, options.mode)
            }
        };

    // Emit notice when debug output is enabled and the transform degraded to passthrough
    // due to a structural safety cap. The notice goes to stderr to avoid polluting stdout.
    if stdin_degraded {
        crate::debug_log!(
            "[skim] notice: input exceeds a structural cap in {:?} mode \
             (size or nesting) — degraded to passthrough",
            options.mode
        );
    }

    // Determine parse quality tier before guardrail.
    let parse_tier = Some(parse_tier_from(
        options.mode,
        stdin_has_errors,
        stdin_degraded,
    ));

    let DefaultView {
        output: final_output,
        guardrail_triggered,
        served,
        view_differs,
        bound,
        parse_tier,
    } = if options.trunc.char_budget.is_some() {
        default_view(
            &buffer,
            Some(language),
            hint_path,
            &options,
            cascade::CharBudgetRung {
                text: transformed,
                line_map: stdin_line_map,
                has_errors: stdin_has_errors,
                degraded: stdin_degraded,
            },
            crate::output::BoundShape::Stdin,
        )?
    } else {
        // Apply output guardrail: if compressed output is larger than raw, emit raw instead.
        // Same protection as process_file; token counting happens after so stats reflect
        // the final output. Guardrail comparison uses UN-annotated output.
        //
        // ADR-001: the guardrail also runs when --tokens is set (the cascade path above
        // may have selected a mode that, after elision markers, is still larger than raw).
        // The clone is intentional: disclosure affects view selection and we need `buffer`
        // intact as the raw baseline for view_differs and the transparency marker.
        //
        // ADR-001 amendment 2026-09-24: the guard is charged the stderr disclosure
        // that keeping the compressed view would cost the reader, so a view that
        // cannot pay for its own marker serves raw instead.
        let (final_output, guardrail_triggered) = if options.mode != Mode::Full {
            // Built once, as in `process_file`. stdin has no cache, so the guard
            // charge is this value's only consumer — the construction stays the
            // same so the two paths cannot price the same disclosure differently.
            let view_notice = view_notice_for_mode(&options, stdin_mode);
            let charged = prospective_view_notice(view_notice.as_deref(), &options.trunc, &buffer);
            let outcome = guard_terminated_view(buffer.clone(), transformed, charged)?;
            let triggered = outcome.was_triggered();
            (outcome.into_output(), triggered)
        } else {
            (transformed, false)
        };

        // What the reader actually receives, read off the verdict that decided it.
        // `None` for Mode::Full: the branch above skips the guard entirely, so
        // there is no decision to record (and a full-mode label can cost context
        // without ever having moved a guard verdict — ADR-001, 2026-09-24).
        let served = served_from_guard(options.mode, guardrail_triggered);

        // consistency-7: apply --max-lines / --last-lines to stdin when the guardrail
        // served raw (the compressed path already applies the bound via the core
        // transform; the raw path does not — PF-033 / ADR-016).
        //
        // enforce_line_bounds also returns the source-space line map for -n annotation
        // (PF-019 / complexity-2: the identity map used for guardrail-triggered paths
        // is wrong after --last-lines truncation, labelling tail lines as 1..N instead
        // of their actual source positions).
        let (final_output, post_trunc_map) = if guardrail_triggered
            && (options.trunc.max_lines.is_some() || options.trunc.last_lines.is_some())
        {
            enforce_line_bounds(&final_output, Some(language), &options.trunc, &buffer)
        } else {
            (final_output, None)
        };

        // Transparency marker: did the transformation produce a different view?
        // Computed AFTER post-guardrail truncation so a bound that cuts makes the
        // view lossy (view_differs = true), triggering the ADR-011 class-1 marker.
        // When the guardrail served raw and no truncation was applied,
        // final_output == buffer and view_differs is correctly false.
        //
        // B3 / ADR-011 class 1: view_differs is unconditional — does NOT require
        // SKIM_REWRITTEN_FROM to be set.
        let view_differs = final_output != buffer;

        // Apply line number formatting AFTER guardrail and post-guardrail truncation,
        // BEFORE token stats.
        // When the guardrail served raw output, stdin_line_map (computed for the
        // compressed view) has the wrong entry count for the raw text and must not be
        // used.  Mirror the file-path logic: only use stdin_line_map when the guardrail
        // did NOT trigger; for the guardrail path fall back to post_trunc_map or None
        // (apply_line_numbers uses the identity map when combined_map is None).
        let combined_map = if guardrail_triggered {
            post_trunc_map
        } else {
            post_trunc_map.or(stdin_line_map)
        };
        let final_output = apply_line_numbers(
            final_output,
            options.line_numbers,
            guardrail_triggered,
            combined_map,
        );
        DefaultView {
            output: final_output,
            guardrail_triggered,
            served,
            view_differs,
            bound: None,
            parse_tier,
        }
    };

    // Only pay the tiktoken BPE cost on the main thread when --show-stats
    // is set. Analytics background threads compute their own token counts.
    let (orig_tokens, trans_tokens) = if options.show_stats {
        tokens::count_token_pair(&buffer, &final_output)
    } else {
        (None, None)
    };

    // Display counts use the whole input. Keep the raw buffer for a separate
    // window count off the main thread, even when display counts exist.
    debug_assert!(
        options.show_stats || orig_tokens.is_none(),
        "BUG(process_stdin): show_stats=false but orig_tokens is Some — \
         token counts must not be present when show_stats is false \
         (stdin_raw invariant violated)"
    );
    let stdin_raw = (!options.show_stats || raw_window(options.mode, options.trunc).is_some())
        .then_some(buffer);

    Ok(ProcessResult {
        output: final_output,
        original_tokens: orig_tokens,
        transformed_tokens: trans_tokens,
        guardrail_triggered,
        served,
        parse_tier,
        language: Some(language),
        stdin_raw,
        view_differs,
        bound,
        token_mode: (stdin_mode != options.mode).then_some(stdin_mode),
    })
}

/// Process a single file and return transformed content with optional token statistics.
pub(crate) fn process_file(path: &Path, options: ProcessOptions) -> anyhow::Result<ProcessResult> {
    // ONE derivation for the whole read. The cache READ key below and the
    // cache WRITE key at the end of this function both take their number
    // from `notice_bytes`. The ADR-001 guard charge uses the same notice
    // unless `--tokens` steps down ([`charged_view_notice`], #681). Separate
    // derivations made the two keys agree by coincidence rather than by
    // construction, and a read key that disagrees with its write key serves
    // another invocation's stdout with no error (`cache::CacheKeyParams`).
    //
    // `view_notice_absolute` short-circuits on batch/full BEFORE it reads the
    // environment, so hoisting the call here costs a batch read nothing.
    let view_notice = view_notice_absolute(&options);
    let notice_bytes = view_notice_cache_bytes(view_notice.as_deref());

    let contents = read_and_validate(path, true)?;
    if let Some(result) = try_cached_result(path, &contents, &options, notice_bytes) {
        return Ok(result);
    }

    let (result, mode_used, has_errors, line_map, degraded) =
        run_transform(&contents, path, &options)?;
    let token_mode = (mode_used != options.mode).then_some(mode_used);

    // Effective language, resolved exactly as run_transform resolves it: explicit
    // override, then extension, then a shebang sniff.  `None` means detection
    // failed, which drives both the degrade notice below and the comment prefix
    // of the post-guardrail elision marker.
    let language = effective_language(path, &contents, &options);

    // In debug mode, report why the transform returns raw text.
    // The language is unknown, or the input reaches a size or nesting cap.
    if degraded {
        if language.is_some() {
            crate::debug_log!(
                "[skim] notice: input exceeds a structural cap in {:?} mode \
                 (size or nesting) — degraded to passthrough",
                options.mode
            );
        } else {
            crate::debug_log!(
                "[skim] notice: unknown language for '{}' — degraded to lossless passthrough. \
                 Use --language to specify, or SKIM_PASSTHROUGH=1 to bypass.",
                path.display()
            );
        }
    }

    // Determine parse quality tier before guardrail (guardrail may swap output,
    // but the parse tier reflects the transformation, not the final selection).
    let parse_tier = Some(parse_tier_from(options.mode, has_errors, degraded));

    let DefaultView {
        output: final_output,
        guardrail_triggered,
        served,
        view_differs,
        bound,
        parse_tier,
    } = if options.trunc.char_budget.is_some() {
        default_view(
            &contents,
            language,
            Some(path),
            &options,
            cascade::CharBudgetRung {
                text: result,
                line_map,
                has_errors,
                degraded,
            },
            crate::output::BoundShape::File,
        )?
    } else {
        // Apply output guardrail: if compressed output is larger than raw, emit raw instead.
        // Token counting happens AFTER this decision so stats reflect the final output.
        // Guardrail comparison uses UN-annotated output (before line number formatting).
        //
        // ADR-001: the guardrail also runs when --tokens is set (the cascade may have
        // selected a mode that, after elision markers, is still larger than raw).
        // The clone is intentional: disclosure affects view selection and we need
        // `contents` intact as the raw baseline for view_differs and the transparency
        // marker below.
        //
        // ADR-001 amendment 2026-09-24: the guard is charged the stderr disclosure
        // that keeping the compressed view would cost the reader, so a view that
        // cannot pay for its own marker serves raw instead.
        let (final_output, guardrail_triggered) = if options.mode != Mode::Full {
            let served_notice = charged_view_notice(&options, token_mode, view_notice.clone());
            let charged =
                prospective_view_notice(served_notice.as_deref(), &options.trunc, &contents);
            let outcome = guard_terminated_view(contents.clone(), result, charged)?;
            let triggered = outcome.was_triggered();
            (outcome.into_output(), triggered)
        } else {
            (result, false)
        };

        // See `served_from_guard`: recorded from the verdict, never inferred from
        // `parse_tier`, which is computed above — before this decision exists.
        let served = served_from_guard(options.mode, guardrail_triggered);

        // Post-guardrail line-bound enforcement (#317 / ADR-002 / PF-033).
        //
        // The guardrail may return raw `contents` when the compressed output (with
        // elision markers) exceeded raw in tokens.  Raw contents are still subject to
        // `--max-lines` / `--last-lines`; apply the bound here ONLY when the guardrail
        // fired so that raw is capped.
        //
        // When the guardrail did NOT fire (compressed output selected), the core
        // transform already applied the bound correctly via `simple_line_truncate` /
        // `simple_last_line_truncate_with_start`.  The outer pass must NOT re-apply on
        // already-bounded output: PF-033 shows that re-applying over text that already
        // has a synthetic marker line counts the marker as a source line (wrong
        // coordinate space — ADR-017) and undoes the ADR-016 N=1 carve-out (the inner
        // pass emits 2 lines for N=1 but the outer pass then sees 2 > 1 and keeps
        // only the marker alone with zero content lines).
        //
        // enforce_line_bounds also returns the source-space line map for -n annotation
        // (complexity-2 / PF-019): using the identity map on a tail-truncated view
        // labels retained lines as 1..N instead of their actual source positions.
        let (final_output, post_trunc_map) = if guardrail_triggered
            && (options.trunc.max_lines.is_some() || options.trunc.last_lines.is_some())
        {
            enforce_line_bounds(&final_output, language, &options.trunc, &contents)
        } else {
            (final_output, None)
        };

        // Transparency marker: did transformation produce a different view than raw bytes?
        // Computed AFTER post-guardrail truncation so a bound that cuts the raw view
        // correctly makes view_differs true (ADR-011 class 1: the truncation is lossy,
        // so the marker must fire).  When the guardrail served raw and no truncation was
        // applied, final_output == contents and view_differs is correctly false.
        //
        // B3 / ADR-011 class 1: unconditional — does NOT require SKIM_REWRITTEN_FROM.
        let view_differs = final_output != contents;

        // Apply line number formatting AFTER guardrail and post-guardrail truncation,
        // BEFORE cache write and token stats.
        // AC-12: Cache key includes line_numbers (handled in cache::read_cache/write_cache).
        //
        // When the guardrail served raw output (guardrail_triggered = true), the
        // transform's line_map was computed for the *compressed* view and has fewer
        // entries than the raw text.  Using it to annotate the raw output produces a
        // misaligned map (leading blank lines get the wrong source numbers, and later
        // lines shift by however many entries were dropped — #476 / PF-019 regression).
        //
        // Correct logic:
        //   - guardrail triggered + truncation applied → use post_trunc_map (it was
        //     built from the raw text by enforce_line_bounds, so entry count matches)
        //   - guardrail triggered + no truncation    → pass None; apply_line_numbers
        //     falls back to the identity map, which is correct for the raw text
        //   - guardrail NOT triggered               → use post_trunc_map (from
        //     --max-lines/--last-lines on the compressed view) or line_map (from the
        //     transform), whichever is set
        let combined_map = if guardrail_triggered {
            post_trunc_map // None unless truncation was also applied
        } else {
            post_trunc_map.or(line_map)
        };
        let final_output = apply_line_numbers(
            final_output,
            options.line_numbers,
            guardrail_triggered,
            combined_map,
        );
        DefaultView {
            output: final_output,
            guardrail_triggered,
            served,
            view_differs,
            bound: None,
            parse_tier,
        }
    };

    // Only pay the tiktoken BPE cost on the main thread when --show-stats
    // is set. Analytics background threads compute their own token counts.
    let (orig_tokens, trans_tokens) = if options.show_stats {
        tokens::count_token_pair(&contents, &final_output)
    } else {
        (None, None)
    };

    // Cache the transform result (post-guardrail, post-line-number-formatting).
    // Cache write failures are non-fatal; don't fail the transformation.
    if options.use_cache {
        let _ = cache::write_cache(&cache::CacheWriteParams {
            key: cache::CacheKeyParams {
                path,
                source: &contents,
                language,
                mode: options.mode,
                trunc: options.trunc,
                line_numbers: options.line_numbers,
                // The guard's verdict — and therefore these bytes — depend on
                // the disclosure's size, which is not otherwise in the key.
                // Same `notice_bytes` the read key above used.
                notice_bytes,
                symbol: None,
            },
            content: &final_output,
            original_tokens: orig_tokens,
            transformed_tokens: trans_tokens,
            effective_mode: token_mode,
            parse_tier: parse_tier.map(str::to_string),
            // consistency-2: store the authoritative view_differs so the
            // cache-hit path does not have to re-derive it from the mode.
            view_differs,
            notice: None,
            bound,
        });
    }

    // `language` doubles as the analytics language: for unknown-language
    // passthrough it is None (zero-savings row).
    Ok(ProcessResult {
        output: final_output,
        original_tokens: orig_tokens,
        transformed_tokens: trans_tokens,
        guardrail_triggered,
        served,
        parse_tier,
        language,
        stdin_raw: None,
        view_differs,
        bound,
        token_mode,
    })
}

/// Read one named declaration of `path` (`skim FILE --symbol NAME`).
///
/// The result is the raw source lines of every declaration `name` selects
/// (see [`symbol::select`]), bounded by `--max-lines` / `--last-lines` and
/// numbered by `--line-numbers` after the selection, so line numbers start at
/// the declaration's first line. No mode transform and no ADR-001 guard run:
/// the selection is the view the reader asked for.
///
/// The caller has rejected the option mixes that cannot mean a symbol read
/// (stdin, several files, a mode, a token budget). A [`symbol::SymbolError`]
/// in the error chain carries the exit code of the other refusals.
///
/// A cache entry is keyed by the symbol name and any explicit language. It
/// carries the stderr notice, so a warm read prints what the cold read printed.
/// Only a read that succeeded writes an entry. The result is not a
/// [`ProcessResult`] because the caller records no analytics row for it.
/// The parser can expose Rust macro items, but selection and output always
/// use the original file bytes.
///
/// The Markdown nesting check uses exit 3 because a section is unavailable
/// without a parse. The whole-file reader can still serve the original bytes.
pub(crate) fn process_symbol_file(
    path: &Path,
    name: &str,
    options: ProcessOptions,
) -> anyhow::Result<SymbolRead> {
    // A language known from the flag or the extension is judged before the
    // cache is read, so a refused file never meets a stored entry.
    let known_language = options
        .explicit_lang
        .or_else(|| detect_language_from_path(path));
    if let Some(language) = known_language {
        symbol::require_supported(language, path)?;
    }

    let contents = read_and_validate(path, true)?;
    let key = cache::CacheKeyParams {
        path,
        source: &contents,
        language: known_language.or_else(|| detect_language_from_shebang(&contents)),
        mode: Mode::Full,
        trunc: options.trunc,
        line_numbers: options.line_numbers,
        notice_bytes: 0,
        symbol: Some(cache::SymbolKey {
            name,
            explicit_lang: options.explicit_lang,
        }),
    };

    if options.use_cache
        && let Some(read) = cached_symbol_read(&key, options.show_stats)
    {
        return Ok(read);
    }

    let language = known_language
        .or_else(|| detect_language_from_shebang(&contents))
        .ok_or_else(|| symbol::unknown_language(path))?;
    symbol::require_supported(language, path)?;

    use rskim_core::{MARKDOWN_NESTING_WHAT, SkimError, markdown_sections, parse_macro_items};

    let mut parser = Parser::new_for_path(language, path)?;
    let parsed = parse_macro_items(&mut parser, &contents)
        .map_err(|error| match error {
            SkimError::ComplexityLimit {
                what: MARKDOWN_NESTING_WHAT,
                ..
            } => anyhow::Error::from(symbol::SymbolError::Unsupported(format!(
                "--symbol cannot read Markdown (file {path:?}): {error}; omit --symbol, or use --max-lines"
            ))),
            other => other.into(),
        })?;
    let (scan, query) = if language == Language::Markdown {
        (markdown_sections(&parsed.tree, &contents), name.trim())
    } else {
        (declarations(&parsed.tree, &contents, language), name)
    };
    let matches = symbol::select(&scan.decls, query);
    if matches.is_empty() {
        let unread = symbol::unread_macro_blocks_with_name(&contents, &parsed.not_read, query);
        return Err(symbol::not_found(path, query, &scan, language, unread).into());
    }

    let selected = if language == Language::Markdown {
        symbol::render_markdown(path, &contents, &matches, query, &scan)
    } else {
        symbol::render(path, &contents, &matches, query, scan.truncated)
    };
    let output = bound_and_number(&selected, language, options);

    let (original_tokens, transformed_tokens) = if options.show_stats {
        tokens::count_token_pair(&contents, &output)
    } else {
        (None, None)
    };

    // Cache write failures are non-fatal; the read itself succeeded.
    if options.use_cache {
        let _ = cache::write_cache(&cache::CacheWriteParams {
            key,
            content: &output,
            original_tokens,
            transformed_tokens,
            effective_mode: None,
            parse_tier: None,
            view_differs: true,
            notice: Some(&selected.notice),
            bound: None,
        });
    }

    Ok(SymbolRead {
        output,
        notice: selected.notice,
        original_tokens,
        transformed_tokens,
    })
}

/// The stored result of an earlier `--symbol` read with the same key, if any.
///
/// An entry without its notice is not served: the notice is unconditional.
fn cached_symbol_read(key: &cache::CacheKeyParams<'_>, show_stats: bool) -> Option<SymbolRead> {
    let hit = cache::read_cache(key)?;
    let notice = hit.notice?;
    let (original_tokens, transformed_tokens) = match (hit.original_tokens, hit.transformed_tokens)
    {
        (Some(original), Some(transformed)) => (Some(original), Some(transformed)),
        _ if show_stats => tokens::count_token_pair(key.source, &hit.content),
        _ => (None, None),
    };
    Some(SymbolRead {
        output: hit.content,
        notice,
        original_tokens,
        transformed_tokens,
    })
}

/// Apply `--max-lines` / `--last-lines`, then `--line-numbers`, to the
/// selected text. The bounds count the selected lines, and the numbers are
/// the source line numbers of those lines.
fn bound_and_number(
    selected: &symbol::Rendered,
    language: Language,
    options: ProcessOptions,
) -> String {
    let (output, bounded_map) = enforce_line_bounds(
        &selected.text,
        Some(language),
        &options.trunc,
        &selected.text,
    );
    if options.line_numbers {
        let map = compose_line_maps(&selected.line_map, bounded_map);
        crate::format::format_with_line_numbers(&output, &map)
    } else {
        output
    }
}

/// Source line numbers for text that a line bound cut after a selection.
///
/// `selected[i]` is the source line of line `i + 1` of the selected text, or
/// `0` for a header line. `bounded` is the map [`enforce_line_bounds`] built
/// over that text: entries are 1-based positions in the selected text, and `0`
/// marks the elision marker. `None` means no bound cut anything.
fn compose_line_maps(selected: &[usize], bounded: Option<Vec<usize>>) -> Vec<usize> {
    match bounded {
        None => selected.to_vec(),
        Some(map) => map
            .into_iter()
            .map(|position| match position {
                0 => 0,
                n => selected.get(n - 1).copied().unwrap_or(0),
            })
            .collect(),
    }
}

/// Write a `--symbol` result: the lines to stdout, the notice to stderr.
///
/// The notice is unconditional (ADR-011 class 1): the reader sees part of the
/// file. It is written before the lines, so a harness that shows only the
/// start of a large joined output still shows it (see
/// [`write_result_and_stats`]). Write failures use bare `?` so a closed pipe
/// stays recognisable at the top-level boundary.
#[allow(clippy::disallowed_methods)] // Result emitter; BufWriter wraps the single stdout lock for coherent output
pub(crate) fn write_symbol_result(result: &SymbolRead, show_stats: bool) -> anyhow::Result<()> {
    // Fallible on purpose: a closed stderr must not panic before the lines.
    let _ = writeln!(io::stderr().lock(), "{}", result.notice);

    let stdout = io::stdout();
    let mut writer = BufWriter::new(stdout.lock());
    write!(writer, "{}", result.output)?;
    writer.flush()?;

    if show_stats {
        report_token_stats(result.original_tokens, result.transformed_tokens, "");
    }
    Ok(())
}

/// Read a file and validate it doesn't exceed the maximum input size.
///
/// Public thin wrapper over `read_and_validate` for use by the background
/// analytics re-read path (`analytics::RawSource::Reread`).  Reuses the
/// 50 MB guard and naturally rejects TOCTOU-grown files.
pub(crate) fn read_source(path: &std::path::Path) -> anyhow::Result<String> {
    read_and_validate(path, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_shebang_transform_keeps_source_map_without_displayed_numbers() {
        let source = "#!/usr/bin/env python3\ndef sample():\n    return 42\n";
        let options = notice_opts(
            Mode::Structure,
            TruncationOptions {
                char_budget: Some(crate::output::MAX_STDOUT_CHARS),
                ..Default::default()
            },
            false,
        );
        let (text, _, _, map, degraded) =
            run_transform(source, Path::new("script"), &options).unwrap();
        assert!(!degraded);
        assert!(map.is_some());
        let unbudgeted = ProcessOptions {
            trunc: TruncationOptions::default(),
            ..options
        };
        assert_eq!(
            text,
            run_transform(source, Path::new("script"), &unbudgeted)
                .unwrap()
                .0
        );
    }

    #[test]
    fn bound_outcomes_measure_print_and_charge_one_notice() {
        use crate::output::{BoundNotice, BoundShape};

        #[derive(Clone, Copy, Debug)]
        enum Outcome {
            Unchanged,
            Raw,
            StepDown,
            Cut,
            AssemblyFallback,
            NumberedCut,
        }

        for outcome in [
            Outcome::Unchanged,
            Outcome::Raw,
            Outcome::StepDown,
            Outcome::Cut,
            Outcome::AssemblyFallback,
            Outcome::NumberedCut,
        ] {
            let limit = 600;
            let numbered = matches!(outcome, Outcome::NumberedCut);
            let mut options = ProcessOptions {
                line_numbers: numbered,
                ..notice_opts(
                    Mode::Structure,
                    TruncationOptions {
                        char_budget: Some(limit),
                        ..Default::default()
                    },
                    false,
                )
            };
            let (raw, text, language, map) = match outcome {
                Outcome::Unchanged | Outcome::AssemblyFallback => {
                    ("x".repeat(5000), "kept view\n".to_owned(), None, None)
                }
                Outcome::Raw => ("界".repeat(limit - 1), "a".repeat(limit - 20), None, None),
                Outcome::StepDown => {
                    let raw = format!(
                        "pub struct Kept {{ pub value: usize }}\n{}",
                        (0..40)
                            .map(|n| format!(
                                "pub fn item{n}() {{ let value = {n}; println!(\"{{value}}\"); }}\n"
                            ))
                            .collect::<String>()
                    );
                    let mut config = cascade::build_config(Mode::Structure, &options.trunc);
                    config.line_numbers = true;
                    let (text, _, map, _) =
                        transform_with_line_map(&raw, Language::Rust, &config).unwrap();
                    (raw, text, Some(Language::Rust), map)
                }
                Outcome::Cut | Outcome::NumberedCut => (
                    format!("{}\n", vec!["x".repeat(500); 10].join("\n")),
                    format!("{}\n", vec!["a".repeat(100); 10].join("\n")),
                    Some(Language::Json),
                    Some((1..=10).collect()),
                ),
            };
            if matches!(outcome, Outcome::Cut | Outcome::NumberedCut) {
                let bound = BoundNotice {
                    mode: Mode::Structure,
                    default_view_chars: annotated_chars(&text, &options, map.as_deref())
                        + notice_chars(options.mode, true, None),
                    cut: true,
                    shape: BoundShape::File,
                };
                let candidate = format!(
                    "{}\n{}\n{}",
                    "a".repeat(100),
                    "a".repeat(100),
                    elision_marker_line(
                        Some(Language::Json),
                        8,
                        ElidedSide::Truncated,
                        Some(ELISION_HINT)
                    )
                );
                // Two plain lines fit exactly. Number prefixes must reduce that
                // selection, not turn the final assembly into a bare marker.
                options.trunc.char_budget = Some(
                    candidate.chars().count() + notice_chars(options.mode, true, Some(bound)) + 2,
                );
            }
            let limit = options.trunc.char_budget.unwrap();
            let mut view = default_view(
                &raw,
                language,
                None,
                &options,
                cascade::CharBudgetRung {
                    text,
                    line_map: map,
                    has_errors: false,
                    degraded: false,
                },
                BoundShape::File,
            )
            .unwrap();
            if matches!(outcome, Outcome::AssemblyFallback) {
                // Exercise the final check with an oversized assembly. Valid
                // rung estimates normally prevent this fail-closed path.
                let mut bound = BoundNotice {
                    mode: Mode::Structure,
                    default_view_chars: 52000,
                    cut: false,
                    shape: BoundShape::File,
                };
                let oversized = "x".repeat(limit - notice_chars(bound.mode, true, Some(bound)));
                view.output =
                    enforce_default_assembly(oversized, &raw, language, &mut bound, limit);
                view.bound = Some(bound);
                view.view_differs = true;
                view.served = None;
            }
            match outcome {
                Outcome::Unchanged => {
                    assert_eq!(view.output, "kept view\n");
                    assert_eq!(view.bound, None);
                }
                Outcome::Raw => {
                    assert_eq!(view.output, raw);
                    assert!(!view.view_differs);
                    assert_eq!(view.bound, None);
                }
                Outcome::StepDown => {
                    let bound = view.bound.unwrap();
                    assert_eq!(bound.mode, Mode::Types);
                    assert!(!bound.cut);
                    assert!(view.output.contains("Kept"));
                }
                Outcome::Cut | Outcome::NumberedCut => {
                    assert!(view.bound.unwrap().cut);
                    assert!(view.output.contains(&"a".repeat(100)));
                    assert!(
                        view.output
                            .lines()
                            .last()
                            .unwrap()
                            .contains("lines truncated")
                    );
                    assert_eq!(view.output.lines().count(), if numbered { 2 } else { 3 });
                    if numbered {
                        assert!(view.output.starts_with("1\t"));
                        assert!(!view.output.lines().last().unwrap().contains('\t'));
                    }
                }
                Outcome::AssemblyFallback => {
                    assert!(view.bound.unwrap().cut);
                    assert_eq!(view.output.lines().count(), 1);
                    assert!(view.output.contains("1 line truncated"));
                }
            }

            let result = ProcessResult {
                output: view.output,
                original_tokens: None,
                transformed_tokens: None,
                guardrail_triggered: view.guardrail_triggered,
                served: view.served,
                parse_tier: view.parse_tier,
                language,
                stdin_raw: None,
                view_differs: view.view_differs,
                bound: view.bound,
                token_mode: None,
            };
            // The final fit check measures annotated stdout. The cut's prefix
            // estimate reserves space; it does not add a second notice cost.
            let measured = result.output.chars().count()
                + notice_chars(options.mode, result.view_differs, result.bound);
            let printed =
                single_file_notice(options.mode.name(), result.view_differs, result.bound);
            let printed_chars = printed
                .as_ref()
                .map_or(0, |notice| notice.line().chars().count());
            assert_eq!(
                measured,
                result.output.chars().count() + printed_chars,
                "{outcome:?}"
            );
            assert!(measured < limit, "{outcome:?}: {measured}");
            let charged = crate::file_analytics_notice(&result, options.mode.name());
            assert_eq!(charged, printed, "{outcome:?}");
            if let Some(notice) = charged {
                assert_eq!(notice.bytes(), printed.as_ref().unwrap().line().len());
            }
        }
    }

    #[test]
    fn cut_rung_reserves_the_final_newline_at_an_exact_candidate_boundary() {
        use crate::output::{BoundNotice, BoundShape};
        for trailing in ["\n", ""] {
            let text = format!("{}{trailing}", vec!["a".repeat(100); 10].join("\n"));
            let raw = "x".repeat(5000);
            let bound = BoundNotice {
                mode: Mode::Structure,
                default_view_chars: text.chars().count()
                    + usize::from(trailing.is_empty())
                    + notice_chars(Mode::Structure, true, None),
                cut: true,
                shape: BoundShape::File,
            };
            let candidate = format!(
                "{}\n{}\n{}",
                "a".repeat(100),
                "a".repeat(100),
                elision_marker_line(
                    Some(Language::Json),
                    8,
                    ElidedSide::Truncated,
                    Some(ELISION_HINT)
                )
            );
            for extra in [0, 1] {
                let limit = candidate.chars().count()
                    + notice_chars(Mode::Structure, true, Some(bound))
                    + 1
                    + extra;
                let options = notice_opts(
                    Mode::Structure,
                    TruncationOptions {
                        char_budget: Some(limit),
                        ..Default::default()
                    },
                    false,
                );
                let view = default_view(
                    &raw,
                    Some(Language::Json),
                    None,
                    &options,
                    cascade::CharBudgetRung {
                        text: text.clone(),
                        line_map: None,
                        has_errors: false,
                        degraded: false,
                    },
                    BoundShape::File,
                )
                .unwrap();
                let kept = 1 + extra;
                let expected = format!(
                    "{}\n{}\n",
                    vec!["a".repeat(100); kept].join("\n"),
                    elision_marker_line(
                        Some(Language::Json),
                        10 - kept,
                        ElidedSide::Truncated,
                        Some(ELISION_HINT)
                    )
                );
                assert_eq!(view.output, expected, "extra={extra}");
                assert_eq!(view.bound, Some(bound));
                assert!(
                    view.output.chars().count() + notice_chars(options.mode, true, view.bound)
                        < limit
                );
            }
        }
    }

    #[test]
    fn final_character_check_keeps_output_one_character_below_the_limit() {
        use crate::output::{BoundNotice, BoundShape};
        let limit = 600;
        let mut bound = BoundNotice {
            mode: Mode::Full,
            default_view_chars: 52000,
            cut: false,
            shape: BoundShape::File,
        };
        let output = "界".repeat(limit - 2 - notice_chars(Mode::Full, true, Some(bound)));
        let expected = format!("{output}\n");
        let result = enforce_default_assembly(output, "first\nsecond\n", None, &mut bound, limit);
        assert_eq!(result, expected);
        assert!(!bound.cut);
        assert_eq!(
            result.chars().count() + notice_chars(Mode::Full, true, Some(bound)),
            limit - 1
        );
    }

    #[test]
    fn unchanged_default_view_keeps_only_totals_below_the_limit() {
        let limit = 600;
        let options = notice_opts(
            Mode::Structure,
            TruncationOptions {
                char_budget: Some(limit),
                ..Default::default()
            },
            false,
        );
        let raw = "x".repeat(5000);
        for shortfall in [1, 0] {
            let text = "a".repeat(limit - shortfall - 1 - notice_chars(options.mode, true, None));
            let view = default_view(
                &raw,
                None,
                None,
                &options,
                cascade::CharBudgetRung {
                    text: text.clone(),
                    line_map: None,
                    has_errors: false,
                    degraded: false,
                },
                crate::output::BoundShape::File,
            )
            .unwrap();
            if shortfall == 1 {
                assert_eq!(view.output, format!("{text}\n"));
                assert_eq!(view.bound, None);
                assert_eq!(view.served, Some(crate::output::Served::Transformed));
            } else {
                assert_ne!(view.output, text);
                assert!(view.bound.unwrap().cut);
            }
        }
    }

    #[test]
    fn added_default_newline_does_not_turn_a_byte_saving_into_a_tie() {
        let options = notice_opts(
            Mode::Structure,
            TruncationOptions {
                char_budget: Some(crate::output::MAX_STDOUT_CHARS),
                ..Default::default()
            },
            false,
        );
        let text = "a".repeat(5_000);
        let notice = view_notice_absolute(&options).unwrap();
        let raw = "x".repeat(text.len() + notice.len() + 1);
        let view = default_view(
            &raw,
            None,
            None,
            &options,
            cascade::CharBudgetRung {
                text,
                line_map: None,
                has_errors: false,
                degraded: false,
            },
            crate::output::BoundShape::File,
        )
        .unwrap();
        assert!(view.guardrail_triggered);
        assert_eq!(view.output, raw);
    }

    #[test]
    fn raw_default_view_keeps_only_totals_below_the_limit() {
        let limit = 600;
        let options = notice_opts(
            Mode::Structure,
            TruncationOptions {
                char_budget: Some(limit),
                ..Default::default()
            },
            false,
        );
        for shortfall in [1, 0] {
            // Unicode makes raw larger in bytes. The guard keeps the candidate,
            // but its notice makes it too large in characters.
            let raw = "界".repeat(limit - shortfall);
            let text = "a".repeat(limit - 20);
            let view = default_view(
                &raw,
                None,
                None,
                &options,
                cascade::CharBudgetRung {
                    text,
                    line_map: None,
                    has_errors: false,
                    degraded: false,
                },
                crate::output::BoundShape::File,
            )
            .unwrap();
            if shortfall == 1 {
                assert_eq!(view.output, raw);
                assert_eq!(view.bound, None);
                assert!(!view.view_differs);
                assert!(view.guardrail_triggered);
                assert_eq!(view.served, None);
            } else {
                assert_ne!(view.output, raw);
                assert!(view.bound.unwrap().cut);
            }
        }
    }

    #[test]
    fn final_character_check_fails_closed_at_and_above_the_limit() {
        use crate::output::{BoundNotice, BoundShape, MAX_STDOUT_CHARS};
        for extra in [0, 1] {
            let mut bound = BoundNotice {
                mode: Mode::Full,
                default_view_chars: 52000,
                cut: false,
                shape: BoundShape::File,
            };
            let notice = notice_chars(Mode::Full, true, Some(bound));
            let output = "x".repeat(MAX_STDOUT_CHARS - notice + extra);
            let raw = "first\nsecond\nthird\n";
            let result = enforce_default_assembly(output, raw, None, &mut bound, MAX_STDOUT_CHARS);
            assert_eq!(
                result,
                format!(
                    "{}\n",
                    elision_marker_line(None, 3, ElidedSide::Truncated, Some(ELISION_HINT))
                )
            );
            assert!(bound.cut);
            assert!(crate::output::within_output_limit(
                result.chars().count() + notice_chars(Mode::Full, true, Some(bound))
            ));
        }
    }

    #[test]
    fn over_limit_default_view_serves_unlabelled_raw_when_raw_fits() {
        let options = ProcessOptions {
            trunc: TruncationOptions {
                char_budget: Some(crate::output::MAX_STDOUT_CHARS),
                ..Default::default()
            },
            ..notice_opts(Mode::Structure, TruncationOptions::default(), false)
        };
        let raw = "界".repeat(28900);
        let text = "a".repeat(28950);
        assert!(
            text.chars().count() + notice_chars(Mode::Structure, true, None)
                >= crate::output::MAX_STDOUT_CHARS
        );
        let view = default_view(
            &raw,
            None,
            None,
            &options,
            cascade::CharBudgetRung {
                text,
                line_map: None,
                has_errors: false,
                degraded: false,
            },
            crate::output::BoundShape::File,
        )
        .unwrap();
        assert_eq!(view.output, raw);
        assert_eq!(view.bound, None);
        assert!(!view.view_differs);
        assert_eq!(view.served, None);
    }

    #[test]
    fn bound_notice_replaces_the_legacy_notice_even_for_a_raw_cut() {
        let bound = crate::output::BoundNotice {
            mode: Mode::Full,
            default_view_chars: 52000,
            cut: true,
            shape: crate::output::BoundShape::Stdin,
        };
        for differs in [false, true] {
            assert_eq!(
                single_file_notice("structure", differs, Some(bound)),
                Some(crate::output::bounded_view_marker(bound)),
            );
        }
    }

    #[test]
    #[serial_test::serial]
    fn budgeted_cached_output_keeps_only_totals_below_the_limit() {
        let cache_dir = tempfile::tempdir().unwrap();
        let old_cache_dir = std::env::var_os("SKIM_CACHE_DIR");
        // SAFETY: test-only, serial-gated. Restore the prior value below.
        unsafe { std::env::set_var("SKIM_CACHE_DIR", cache_dir.path()) };
        let source = tempfile::NamedTempFile::with_suffix(".rs").unwrap();
        let contents = "fn original() {}\n";
        fs::write(source.path(), contents).unwrap();
        let options = ProcessOptions {
            use_cache: true,
            trunc: TruncationOptions {
                char_budget: Some(crate::output::MAX_STDOUT_CHARS),
                ..Default::default()
            },
            ..notice_opts(Mode::Structure, TruncationOptions::default(), false)
        };
        for bound in [
            None,
            Some(crate::output::BoundNotice {
                mode: Mode::Types,
                default_view_chars: 52000,
                cut: true,
                shape: crate::output::BoundShape::File,
            }),
        ] {
            for shortfall in [1, 0] {
                let content = "界".repeat(
                    crate::output::MAX_STDOUT_CHARS
                        - shortfall
                        - notice_chars(Mode::Structure, true, bound),
                );
                cache::write_cache(&cache::CacheWriteParams {
                    key: cache::CacheKeyParams {
                        path: source.path(),
                        source: contents,
                        language: effective_language(source.path(), contents, &options),
                        mode: options.mode,
                        trunc: options.trunc,
                        line_numbers: false,
                        notice_bytes: 0,
                        symbol: None,
                    },
                    content: &content,
                    original_tokens: None,
                    transformed_tokens: None,
                    effective_mode: None,
                    parse_tier: None,
                    view_differs: true,
                    notice: None,
                    bound,
                })
                .unwrap();
                let hit = try_cached_result(source.path(), contents, &options, 0);
                if shortfall == 1 {
                    let hit = hit.expect("a total one character below the limit is a hit");
                    assert_eq!(hit.output, content);
                    assert_eq!(hit.bound, bound);
                    assert_eq!(
                        hit.output.chars().count()
                            + notice_chars(options.mode, hit.view_differs, hit.bound),
                        crate::output::MAX_STDOUT_CHARS - 1
                    );
                } else {
                    assert!(hit.is_none(), "a total at the limit is a miss");
                }
            }
        }
        // SAFETY: test-only, serial-gated.
        unsafe {
            match old_cache_dir {
                Some(value) => std::env::set_var("SKIM_CACHE_DIR", value),
                None => std::env::remove_var("SKIM_CACHE_DIR"),
            }
        }
    }

    #[test]
    #[serial_test::serial]
    fn cached_result_preserves_output_and_typed_bound_state() {
        let cache_dir = tempfile::tempdir().unwrap();
        let old_cache_dir = std::env::var_os("SKIM_CACHE_DIR");
        // SAFETY: test-only, serial-gated. Restore the prior value below.
        unsafe { std::env::set_var("SKIM_CACHE_DIR", cache_dir.path()) };
        let source = tempfile::NamedTempFile::with_suffix(".rs").unwrap();
        let contents = "fn original() {}\n";
        fs::write(source.path(), contents).unwrap();
        let options = ProcessOptions {
            use_cache: true,
            trunc: TruncationOptions {
                char_budget: Some(crate::output::MAX_STDOUT_CHARS),
                ..Default::default()
            },
            ..notice_opts(Mode::Structure, TruncationOptions::default(), false)
        };
        for (mode, cut) in [(Mode::Signatures, false), (Mode::Full, true)] {
            let bound = crate::output::BoundNotice {
                mode,
                default_view_chars: 52000,
                cut,
                shape: crate::output::BoundShape::File,
            };
            cache::write_cache(&cache::CacheWriteParams {
                key: cache::CacheKeyParams {
                    path: source.path(),
                    language: effective_language(source.path(), contents, &options),
                    source: contents,
                    mode: options.mode,
                    trunc: options.trunc,
                    line_numbers: false,
                    notice_bytes: 0,
                    symbol: None,
                },
                content: "served output\n",
                original_tokens: None,
                transformed_tokens: None,
                effective_mode: None,
                parse_tier: None,
                view_differs: true,
                notice: None,
                bound: Some(bound),
            })
            .unwrap();
            let warm = try_cached_result(source.path(), contents, &options, 0).unwrap();
            assert_eq!(warm.output, "served output\n");
            assert_eq!(warm.bound, Some(bound));
        }
        // SAFETY: test-only, serial-gated.
        unsafe {
            match old_cache_dir {
                Some(value) => std::env::set_var("SKIM_CACHE_DIR", value),
                None => std::env::remove_var("SKIM_CACHE_DIR"),
            }
        }
    }

    #[test]
    fn no_bound_keeps_the_exact_legacy_notice_and_silent_raw_path() {
        for mode in ["structure", "pseudo", "full"] {
            for differs in [false, true] {
                assert_eq!(
                    single_file_notice(mode, differs, None),
                    crate::output::emitted_notice_cost(
                        crate::output::rewrite_origin().as_deref(),
                        mode,
                        usize::from(differs),
                        1,
                        false,
                    ),
                );
            }
        }
    }

    #[test]
    fn cut_line_map_keeps_only_the_common_prefix_and_leaves_the_marker_unnumbered() {
        let full = "type A = string;\n\ntype B = number;\n";
        let cut = "type A = string;\n\n// ... (8 lines truncated)";
        let map = cut_line_map(cut, full, &[3, 0, 9]);
        assert_eq!(map, [3, 0]);
        assert_eq!(
            apply_line_numbers(cut.into(), true, false, Some(map)),
            "3\ttype A = string;\n\n// ... (8 lines truncated)"
        );
    }

    #[test]
    fn cut_line_map_stops_at_a_changed_line_and_accepts_a_short_map() {
        assert_eq!(
            cut_line_map("same\nchanged\n", "same\noriginal\n", &[7, 8]),
            [7]
        );
        assert_eq!(cut_line_map("same\nnext\n", "same\nnext\n", &[7]), [7]);
        assert!(cut_line_map("marker\n", "content\n", &[7]).is_empty());
    }

    #[test]
    fn line_segments_keep_each_terminator_and_treat_crlf_as_one() {
        let source = "a\rb\nc\r\nd\re\n";
        let segments: Vec<_> = line_segments(source).collect();
        assert_eq!(segments, ["a\r", "b\n", "c\r\n", "d\r", "e\n"]);
        assert_eq!(segments.concat(), source);
        assert_eq!(
            line_segments("é\r\r界").collect::<Vec<_>>(),
            ["é\r", "\r", "界"]
        );
        assert_eq!(line_segments("").count(), 0);
    }

    #[test]
    fn numbered_raw_cr_cut_keeps_the_last_terminator_and_leaves_the_marker_unnumbered() {
        let source = "first\rsecond\rthird\rfourth";
        let cut = raw_line_cut(source, None, 0, |text| !text.contains("third"));
        let marker = elision_marker_line(None, 2, ElidedSide::Truncated, Some(ELISION_HINT));
        assert_eq!(
            number_raw_segment_cut(&cut),
            format!("1\tfirst\r2\tsecond\r{marker}\n")
        );
    }

    #[test]
    fn raw_line_cut_zero_floor_serves_only_the_source_count_marker_when_no_line_fits() {
        let source = "éééééééééé\r\nsecond\r\nthird";
        for language in [None, Some(Language::Rust)] {
            let marker =
                elision_marker_line(language, 3, ElidedSide::Truncated, Some(ELISION_HINT));
            assert_eq!(
                raw_line_cut(source, language, 0, |_| false),
                format!("{marker}\n")
            );
        }
    }

    #[test]
    #[should_panic(expected = "raw line-cut floor must be zero or one")]
    fn raw_line_cut_rejects_a_floor_other_than_zero_or_one() {
        raw_line_cut("first\nsecond\n", None, 2, |_| true);
    }

    #[test]
    fn raw_line_cut_one_floor_preserves_the_token_carve_out_and_crlf() {
        let source = "éééééééééé\r\nsecond\r\nthird";
        assert_eq!(
            raw_line_cut(source, None, 1, |_| false),
            passthrough_with_truncation(source, None, Some(1), None)
        );
        assert_eq!(raw_line_cut(source, None, 1, |_| true), source);
        let cut = raw_line_cut(source, None, 0, |candidate| candidate.lines().count() <= 2);
        assert!(cut.starts_with("éééééééééé\r\n"), "{cut}");
        assert!(cut.contains("2 lines truncated"), "{cut}");
    }

    // ========================================================================
    // report_token_stats tests
    // ========================================================================

    #[test]
    fn report_token_stats_does_not_panic_with_none_values() {
        // Should be a no-op when tokens are None
        report_token_stats(None, None, "");
        report_token_stats(Some(100), None, "");
        report_token_stats(None, Some(50), "");
    }

    #[test]
    fn report_token_stats_does_not_panic_with_valid_values() {
        // Should write to stderr without panicking
        report_token_stats(Some(1000), Some(200), " (test)");
    }

    // ========================================================================
    // read_and_validate tests
    // ========================================================================

    #[test]
    fn read_and_validate_rejects_nonexistent_file() {
        let result = read_and_validate(Path::new("/nonexistent/file.txt"), true);
        assert!(result.is_err());
    }

    /// A source that never ends. It fails once it is read past `trip_at`
    /// bytes, so a reader with no bound ends in an error and not in an
    /// exhausted memory.
    struct EndlessSource {
        served: usize,
        trip_at: usize,
    }

    impl Read for EndlessSource {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if self.served >= self.trip_at {
                return Err(io::Error::other("read past the bound"));
            }
            let len = buf.len().min(self.trip_at - self.served);
            buf[..len].fill(b'x');
            self.served += len;
            Ok(len)
        }
    }

    #[test]
    fn read_capped_stops_reading_a_source_that_never_ends() {
        let source = EndlessSource {
            served: 0,
            trip_at: 64 * 1024,
        };

        let error = read_capped(source, 1024, "").unwrap_err().to_string();

        assert!(
            error.starts_with("File too large: 1025 bytes exceeds maximum of 1024 bytes"),
            "error: {error}"
        );
    }

    #[test]
    fn read_capped_accepts_text_of_exactly_the_limit_and_refuses_one_byte_more() {
        assert_eq!(read_capped(&b"abcd"[..], 4, "").unwrap(), "abcd");
        let hint = "; read the file directly for full text";
        let error = read_capped(&b"abcde"[..], 4, hint).unwrap_err().to_string();
        assert!(error.starts_with("File too large: 5 bytes exceeds maximum of 4 bytes"));
        assert!(error.ends_with(hint));
    }

    #[test]
    fn read_capped_reports_the_size_when_the_cut_falls_inside_a_character() {
        // 'é' is two bytes. A cap of 4 bytes reads 5, and the fifth byte is
        // the first half of the third character.
        let text = "ééééé";

        let error = read_capped(text.as_bytes(), 4, "").unwrap_err().to_string();

        assert!(error.starts_with("File too large:"), "error: {error}");
    }

    #[test]
    fn read_capped_still_refuses_text_that_is_not_utf8() {
        let error = read_capped(&[0xff_u8, 0xfe][..], 16, "")
            .unwrap_err()
            .to_string();

        assert_eq!(error, "stream did not contain valid UTF-8");
    }

    #[cfg(unix)]
    #[test]
    fn read_and_validate_bounds_the_read_of_a_file_that_reports_no_size() {
        // /dev/zero reports a size of 0 and never ends. The read stops at the
        // input cap and fails with the size error.
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("zero.rs");
        std::os::unix::fs::symlink("/dev/zero", &link).unwrap();

        let error = read_and_validate(&link, true).unwrap_err().to_string();

        assert_eq!(
            error,
            format!(
                "File too large: {} bytes exceeds maximum of {MAX_INPUT_SIZE} bytes (50MB)",
                MAX_INPUT_SIZE + 1
            )
        );
    }

    #[cfg(unix)]
    #[test]
    fn read_and_validate_reads_a_named_pipe_within_the_cap() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("pipe.rs");
        let made = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(made.success(), "mkfifo must succeed");
        let writer = {
            let fifo = fifo.clone();
            std::thread::spawn(move || fs::write(fifo, "fn a() {}\n").unwrap())
        };

        let contents = read_and_validate(&fifo, true).unwrap();

        writer.join().unwrap();
        assert_eq!(contents, "fn a() {}\n");
    }

    // ========================================================================
    // parse_tier_from tests (B4-B5)
    // ========================================================================

    #[test]
    fn test_parse_tier_passthrough() {
        assert_eq!(parse_tier_from(Mode::Full, false, false), "passthrough");
        assert_eq!(parse_tier_from(Mode::Full, true, false), "passthrough");
        // degraded is irrelevant for Full mode (always "passthrough")
        assert_eq!(parse_tier_from(Mode::Full, false, true), "passthrough");
    }

    #[test]
    fn test_parse_tier_degraded() {
        assert_eq!(parse_tier_from(Mode::Structure, true, false), "degraded");
        assert_eq!(parse_tier_from(Mode::Signatures, true, false), "degraded");
        assert_eq!(parse_tier_from(Mode::Minimal, true, false), "degraded");
    }

    #[test]
    fn test_parse_tier_full() {
        assert_eq!(parse_tier_from(Mode::Structure, false, false), "full");
        assert_eq!(parse_tier_from(Mode::Signatures, false, false), "full");
        assert_eq!(parse_tier_from(Mode::Types, false, false), "full");
    }

    #[test]
    fn test_parse_tier_complexity_limited() {
        // A file degraded via ComplexityLimit (oversized) must report "degraded",
        // not "full", so analytics and callers are not misled. (#A7 tier-mislabel fix)
        assert_eq!(parse_tier_from(Mode::Structure, false, true), "degraded");
        assert_eq!(parse_tier_from(Mode::Pseudo, false, true), "degraded");
        assert_eq!(parse_tier_from(Mode::Minimal, false, true), "degraded");
    }

    // ========================================================================
    // apply_line_numbers tests
    // ========================================================================

    /// Branch: line_numbers disabled — output is returned unchanged regardless of
    /// guardrail_triggered or computed_map.
    #[test]
    fn apply_line_numbers_disabled_returns_output_unchanged() {
        let output = "fn foo() {}\nfn bar() {}\n".to_string();
        let result = apply_line_numbers(output.clone(), false, false, Some(vec![1, 2]));
        assert_eq!(
            result, output,
            "disabled line numbers must not modify output"
        );

        let result2 = apply_line_numbers(output.clone(), false, true, None);
        assert_eq!(
            result2, output,
            "disabled line numbers must not modify output even when guardrail triggered"
        );
    }

    /// Branch: guardrail_triggered with no computed_map — identity map is applied.
    ///
    /// When `computed_map` is `Some`, it takes priority (post-guardrail truncation
    /// returns the correct source-space map; the identity map would be wrong for
    /// --last-lines). This test covers the no-map guardrail path only.
    #[test]
    fn apply_line_numbers_guardrail_uses_identity_map() {
        let output = "line one\nline two\n".to_string();
        // computed_map is None here; the guardrail path must build its own identity map.
        let result = apply_line_numbers(output.clone(), true, true, None);
        // Identity map annotates each line with its 1-based output line number.
        // format_with_line_numbers uses "<n>\t<content>" format.
        assert!(
            result.contains("1\t") && result.contains("2\t"),
            "guardrail path must annotate both output lines; got: {result:?}"
        );
        // The raw content must still be present.
        assert!(
            result.contains("line one"),
            "output text must survive annotation"
        );
    }

    /// Branch: computed_map is None (serde non-full modes or language detection failure) —
    /// output is returned unannotated even when line_numbers is true.
    #[test]
    fn apply_line_numbers_none_map_skips_annotation() {
        let output = "key: value\n".to_string();
        let result = apply_line_numbers(output.clone(), true, false, None);
        assert_eq!(
            result, output,
            "None computed_map must skip line-number annotation"
        );
    }

    /// Branch: computed_map is Some — the provided map is forwarded to
    /// format_with_line_numbers to produce annotated output.
    #[test]
    fn apply_line_numbers_some_map_annotates_output() {
        // Simulate a 2-line transform output that maps to source lines 1 and 5.
        let output = "fn foo() {}\nfn bar() {}\n".to_string();
        let map = vec![1usize, 5];
        let result = apply_line_numbers(output.clone(), true, false, Some(map));
        // The annotation must include the source line numbers from the provided map.
        // format_with_line_numbers uses "<n>\t<content>" format.
        assert!(
            result.contains("1\t") && result.contains("5\t"),
            "provided map line numbers must appear in output; got: {result:?}"
        );
        assert!(
            result.contains("fn foo()"),
            "content must survive annotation"
        );
    }

    // ========================================================================
    // stdin_passthrough_result tests (Issue C refactor: characterization)
    // ========================================================================

    /// Build ProcessOptions for the stdin-passthrough helper tests.
    fn passthrough_opts(show_stats: bool) -> ProcessOptions {
        ProcessOptions {
            mode: Mode::Structure,
            explicit_lang: None,
            use_cache: false,
            show_stats,
            trunc: TruncationOptions::default(),
            line_numbers: false,
            batch: false,
        }
    }

    /// !show_stats → the raw buffer is retained for background tokenization and
    /// the ProcessResult carries the passthrough tier with no language/tokens.
    #[test]
    fn stdin_passthrough_result_retains_buffer_when_no_stats() {
        let src = "line one\nline two\n";
        let result = stdin_passthrough_result(src.to_string(), &passthrough_opts(false)).unwrap();

        assert_eq!(result.parse_tier, Some("passthrough"));
        assert_eq!(result.language, None);
        assert!(!result.guardrail_triggered);
        assert_eq!(result.original_tokens, None);
        assert_eq!(result.transformed_tokens, None);
        // No truncation options → lossless passthrough.
        assert_eq!(result.output, src);
        // Buffer retained (stdin cannot be re-read).
        assert_eq!(result.stdin_raw.as_deref(), Some(src));
    }

    /// show_stats → the buffer is NOT retained (counts are computed on the main
    /// thread), preserving the stdin_raw invariant.
    #[test]
    fn stdin_passthrough_result_drops_buffer_when_stats() {
        let src = "alpha\nbeta\n";
        let result = stdin_passthrough_result(src.to_string(), &passthrough_opts(true)).unwrap();

        assert_eq!(result.stdin_raw, None);
        assert_eq!(result.output, src);
        assert_eq!(result.parse_tier, Some("passthrough"));
    }

    /// max_lines is honoured on the passthrough with the hinted elision marker.
    #[test]
    fn stdin_passthrough_result_honours_max_lines() {
        let src = "one\ntwo\nthree\nfour\n";
        let mut opts = passthrough_opts(false);
        opts.trunc.max_lines = Some(2);

        let result = stdin_passthrough_result(src.to_string(), &opts).unwrap();

        assert!(
            result
                .output
                .contains(&format!("# ... (3 lines truncated) — {ELISION_HINT}")),
            "truncated passthrough must carry the canonical hinted marker: {:?}",
            result.output
        );
        // Buffer retention is unaffected by truncation.
        assert_eq!(result.stdin_raw.as_deref(), Some(src));
    }

    // ========================================================================
    // passthrough_with_truncation: CRLF byte-fidelity tests (Issue 1 fold-in)
    // ========================================================================

    /// The lossless passthrough must be byte-faithful: CRLF retained lines must
    /// keep their \r\n, not be silently converted to \n.  The old lines()+join("\n")
    /// approach stripped \r, violating #317 and ADR-002.
    #[test]
    fn passthrough_with_truncation_preserves_crlf() {
        let crlf = "line1\r\nline2\r\nline3\r\nline4\r\n";

        // max_lines: first retained line must keep \r\n.
        // n=2 → keep=1 → retain "line1\r\n", omit 3 lines.
        let out = passthrough_with_truncation(crlf, None, Some(2), None);
        assert!(
            out.starts_with("line1\r\n"),
            "max_lines: \\r\\n must be preserved in retained line; got: {out:?}"
        );
        assert!(
            out.contains("lines truncated"),
            "max_lines: elision marker must be present: {out:?}"
        );

        // last_lines: last retained tail line must keep \r\n.
        // n=2 → keep=1 → retain "line4\r\n", omit 3 lines above.
        let out2 = passthrough_with_truncation(crlf, None, None, Some(2));
        assert!(
            out2.ends_with("line4\r\n"),
            "last_lines: \\r\\n must be preserved in tail line; got: {out2:?}"
        );
        assert!(
            out2.contains("lines above"),
            "last_lines: elision marker must be present: {out2:?}"
        );

        // No truncation: entire content returned byte-for-byte.
        let out3 = passthrough_with_truncation(crlf, None, None, None);
        assert_eq!(out3, crlf, "no truncation must be byte-faithful");
    }

    /// LF-only input is unaffected by the split_inclusive change.
    #[test]
    fn passthrough_with_truncation_lf_unaffected() {
        let lf = "alpha\nbeta\ngamma\ndelta\n";

        let out = passthrough_with_truncation(lf, None, Some(2), None);
        assert!(
            out.starts_with("alpha\n"),
            "LF: first line must end with \\n: {out:?}"
        );
        assert!(out.contains("lines truncated"), "{out:?}");

        let out2 = passthrough_with_truncation(lf, None, None, Some(2));
        assert!(
            out2.ends_with("delta\n"),
            "LF: last line must end with \\n: {out2:?}"
        );
        assert!(out2.contains("lines above"), "{out2:?}");
    }

    /// The elision marker adopts the file's own comment syntax and the canonical
    /// A-form phrasing, matching what rskim-core emits on the compressed path.
    /// `None` (detection failed) keeps the neutral `#` prefix.
    #[test]
    fn passthrough_with_truncation_uses_language_comment_prefix() {
        let src = "one\ntwo\nthree\nfour\n";

        let ts = passthrough_with_truncation(src, Some(Language::TypeScript), Some(2), None);
        assert!(
            ts.ends_with(&format!("// ... (3 lines truncated) — {ELISION_HINT}\n")),
            "TypeScript head marker: {ts:?}"
        );

        let md = passthrough_with_truncation(src, Some(Language::Markdown), Some(2), None);
        assert!(
            md.ends_with(&format!(
                "<!-- ... (3 lines truncated) — {ELISION_HINT} -->\n"
            )),
            "Markdown head marker: {md:?}"
        );

        let py = passthrough_with_truncation(src, Some(Language::Python), None, Some(2));
        assert!(
            py.starts_with(&format!("# ... (3 lines above) — {ELISION_HINT}\n")),
            "Python tail marker: {py:?}"
        );

        let unknown = passthrough_with_truncation(src, None, Some(2), None);
        assert!(
            unknown.ends_with(&format!("# ... (3 lines truncated) — {ELISION_HINT}\n")),
            "unknown language falls back to the neutral `#` prefix: {unknown:?}"
        );
    }

    // ========================================================================
    // Prospective view notice — ADR-001 amendment 2026-09-24
    // ========================================================================

    fn notice_opts(mode: Mode, trunc: TruncationOptions, batch: bool) -> ProcessOptions {
        ProcessOptions {
            mode,
            explicit_lang: None,
            use_cache: false,
            show_stats: false,
            trunc,
            line_numbers: false,
            batch,
        }
    }

    /// `Mode::name` is the canonical lowercase mode spelling, and the three
    /// sites that used to derive it independently now read it: the lossy-view
    /// marker (`view_notice_absolute`, which also feeds the cache key),
    /// `main.rs`'s single-file `mode_str`, and `multi.rs`'s aggregate marker
    /// and analytics rows.
    ///
    /// This pins it against the `format!("{:?}", mode).to_lowercase()` those
    /// sites used before, so the substitution is byte-identical for every
    /// variant and a rename of `Mode::name`'s output fails HERE rather than by
    /// silently moving a guard verdict and splitting the cache key.
    #[test]
    fn mode_name_is_the_canonical_lowercase_marker_spelling() {
        for mode in [
            Mode::Structure,
            Mode::Signatures,
            Mode::Types,
            Mode::Full,
            Mode::Minimal,
            Mode::Pseudo,
        ] {
            assert_eq!(
                mode.name(),
                format!("{mode:?}").to_lowercase(),
                "Mode::name must equal the Debug-lowercase spelling the marker, \
                 the cache key and the analytics `mode` column were built on"
            );
        }
    }

    /// The live threading in miniature: build the absolute marker once, then
    /// filter it through the differential rule — exactly what `process_file`
    /// and `process_stdin` do. Returns an owned `String` so the borrow of the
    /// intermediate does not escape into the caller's assertion.
    fn prospective(opts: &ProcessOptions, raw: &str) -> Option<String> {
        let absolute = view_notice_absolute(opts);
        prospective_view_notice(absolute.as_deref(), &opts.trunc, raw).map(str::to_string)
    }

    /// `Mode::Full` skips the guard entirely, so there is no verdict for a
    /// disclosure to move — and nothing for the cache key to separate.
    #[test]
    fn view_notice_absolute_is_none_for_full_mode() {
        let opts = notice_opts(Mode::Full, TruncationOptions::default(), false);
        let absolute = view_notice_absolute(&opts);
        assert!(absolute.is_none(), "full mode never reaches the guard");
        assert_eq!(view_notice_cache_bytes(absolute.as_deref()), 0);
    }

    /// #681: a `--tokens` step-down charges the guard the notice of the served
    /// view, which is the line that prints, not the notice of the requested
    /// mode. A raw line cut serves `full` and prints the `full` notice.
    #[test]
    fn guard_is_charged_the_notice_of_the_served_view() {
        let opts = notice_opts(Mode::Structure, TruncationOptions::default(), false);
        let requested = view_notice_absolute(&opts);
        assert_eq!(
            charged_view_notice(&opts, None, requested.clone()),
            requested
        );
        for served in [Mode::Signatures, Mode::Types, Mode::Full] {
            let charged = charged_view_notice(&opts, Some(served), requested.clone())
                .expect("a step-down has a notice");
            let printed = single_file_notice(served.name(), true, None).expect("printed");
            assert_eq!(format!("{charged}\n"), printed.line(), "{served:?}");
        }
    }

    /// `multi.rs` emits ONE aggregate marker per run, so no single file's
    /// verdict adds a marker: the marginal cost to charge it is zero.
    #[test]
    fn view_notice_absolute_is_none_for_batch_runs() {
        let opts = notice_opts(Mode::Pseudo, TruncationOptions::default(), true);
        let absolute = view_notice_absolute(&opts);
        assert!(
            absolute.is_none(),
            "a batch file pays no marginal disclosure"
        );
        assert_eq!(view_notice_cache_bytes(absolute.as_deref()), 0);
    }

    /// A single-file read pays for its own marker, and the cache key carries
    /// exactly that marker's byte length — not an independently maintained
    /// number that could drift from it.
    #[test]
    fn view_notice_cache_bytes_matches_the_marker_it_charges() {
        let opts = notice_opts(Mode::Pseudo, TruncationOptions::default(), false);
        let marker = view_notice_absolute(&opts).expect("a single-file pseudo read discloses");
        assert_eq!(
            view_notice_cache_bytes(Some(marker.as_str())),
            marker.len(),
            "the key must carry the length of the marker the guard is charged"
        );
        assert!(
            marker.contains("pseudo"),
            "the charged marker names the requested mode: {marker:?}"
        );
    }

    /// THE DIFFERENTIAL RULE.
    ///
    /// When a line bound is set and raw exceeds it, the Passthrough branch
    /// truncates the raw text the guardrail served (`enforce_line_bounds`),
    /// which makes `view_differs` true and prints a byte-identical marker of
    /// its own. Both branches disclose, so the differential is zero. Charging
    /// the absolute cost here would double-count — that is #519.
    #[test]
    fn prospective_notice_is_none_when_bound_truncates_raw() {
        let raw = "one\ntwo\nthree\nfour\nfive\n"; // 5 lines
        let head = notice_opts(
            Mode::Pseudo,
            TruncationOptions {
                max_lines: Some(2),
                ..Default::default()
            },
            false,
        );
        assert!(
            prospective(&head, raw).is_none(),
            "--max-lines cuts raw too, so both branches disclose"
        );
        let tail = notice_opts(
            Mode::Pseudo,
            TruncationOptions {
                last_lines: Some(2),
                ..Default::default()
            },
            false,
        );
        assert!(
            prospective(&tail, raw).is_none(),
            "--last-lines cuts raw too, so both branches disclose"
        );
    }

    /// The mirror: a bound that does NOT cut leaves the raw branch silent, so
    /// the compressed branch's marker is a real differential cost.
    #[test]
    fn prospective_notice_is_charged_when_bound_does_not_cut() {
        let raw = "one\ntwo\n"; // 2 lines — inside the bound
        let opts = notice_opts(
            Mode::Pseudo,
            TruncationOptions {
                max_lines: Some(10),
                ..Default::default()
            },
            false,
        );
        assert!(
            prospective(&opts, raw).is_some(),
            "raw fits the bound, stays silent, and pays nothing — so the \
             compressed view's marker is a cost only it incurs"
        );
    }

    /// The boundary is exact, not an estimate: `simple_line_truncate`,
    /// `simple_last_line_truncate_with_start` and `passthrough_with_truncation`
    /// are all no-ops at `lines <= n` and all cut at `lines > n`.
    #[test]
    fn prospective_notice_boundary_is_exact_at_the_bound() {
        let three = "one\ntwo\nthree\n";
        let at_bound = notice_opts(
            Mode::Pseudo,
            TruncationOptions {
                max_lines: Some(3),
                ..Default::default()
            },
            false,
        );
        assert!(
            prospective(&at_bound, three).is_some(),
            "lines == n: the truncator is a no-op, so raw discloses nothing"
        );
        let over_bound = notice_opts(
            Mode::Pseudo,
            TruncationOptions {
                max_lines: Some(2),
                ..Default::default()
            },
            false,
        );
        assert!(
            prospective(&over_bound, three).is_none(),
            "lines > n: raw is cut and discloses too"
        );
    }

    // ========================================================================
    // process_symbol_file — `skim FILE --symbol NAME`
    // ========================================================================

    const SYMBOL_RUST: &str = "\
fn first() {}

fn long_one() {
    let a = 1;
    let b = 2;
    let c = 3;
    let d = 4;
}

fn last() {}
";

    fn symbol_opts(trunc: TruncationOptions, line_numbers: bool) -> ProcessOptions {
        ProcessOptions {
            mode: Mode::Full,
            explicit_lang: None,
            use_cache: false,
            show_stats: false,
            trunc,
            line_numbers,
            batch: false,
        }
    }

    fn write_source(dir: &tempfile::TempDir, name: &str, source: &str) -> std::path::PathBuf {
        let path = dir.path().join(name);
        fs::write(&path, source).unwrap();
        path
    }

    fn exit_code_of(error: &anyhow::Error) -> Option<u8> {
        error
            .downcast_ref::<crate::symbol::SymbolError>()
            .map(crate::symbol::SymbolError::exit_code)
    }

    #[test]
    fn symbol_read_prints_the_declaration_lines_and_a_notice() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_source(&dir, "a.rs", SYMBOL_RUST);

        let read = process_symbol_file(
            &path,
            "long_one",
            symbol_opts(TruncationOptions::default(), false),
        )
        .unwrap();

        assert_eq!(
            read.output,
            "fn long_one() {\n    let a = 1;\n    let b = 2;\n    let c = 3;\n    let d = 4;\n}\n"
        );
        assert_eq!(
            read.notice,
            "[skim] --symbol \"long_one\": lines 3-8 of 10 shown (2 above, 2 below not shown) — omit --symbol for the whole file"
        );
    }

    #[test]
    fn symbol_read_max_lines_bounds_the_slice_with_its_marker_included() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_source(&dir, "a.rs", SYMBOL_RUST);
        let trunc = TruncationOptions {
            max_lines: Some(3),
            ..Default::default()
        };

        let read = process_symbol_file(&path, "long_one", symbol_opts(trunc, false)).unwrap();

        let lines: Vec<&str> = read.output.lines().collect();
        assert_eq!(
            lines.len(),
            3,
            "N-1 content lines plus the marker: {lines:?}"
        );
        assert_eq!(&lines[..2], ["fn long_one() {", "    let a = 1;"]);
        assert!(
            lines[2].contains("4 lines truncated"),
            "the marker counts slice lines: {}",
            lines[2]
        );
    }

    #[test]
    fn symbol_read_last_lines_keeps_the_tail_of_the_slice() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_source(&dir, "a.rs", SYMBOL_RUST);
        let trunc = TruncationOptions {
            last_lines: Some(3),
            ..Default::default()
        };

        let read = process_symbol_file(&path, "long_one", symbol_opts(trunc, false)).unwrap();

        let lines: Vec<&str> = read.output.lines().collect();
        assert_eq!(
            lines.len(),
            3,
            "the marker plus N-1 content lines: {lines:?}"
        );
        assert!(lines[0].contains("4 lines above"), "{}", lines[0]);
        assert_eq!(&lines[1..], ["    let d = 4;", "}"]);
    }

    #[test]
    fn symbol_read_line_numbers_start_at_the_declaration_first_line() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_source(&dir, "a.rs", SYMBOL_RUST);

        let plain = process_symbol_file(
            &path,
            "long_one",
            symbol_opts(TruncationOptions::default(), true),
        )
        .unwrap();
        assert_eq!(
            plain.output,
            "3\tfn long_one() {\n4\t    let a = 1;\n5\t    let b = 2;\n6\t    let c = 3;\n7\t    let d = 4;\n8\t}\n"
        );

        let head = TruncationOptions {
            max_lines: Some(3),
            ..Default::default()
        };
        let head = process_symbol_file(&path, "long_one", symbol_opts(head, true)).unwrap();
        let head_lines: Vec<&str> = head.output.lines().collect();
        assert_eq!(
            &head_lines[..2],
            ["3\tfn long_one() {", "4\t    let a = 1;"]
        );
        assert!(
            !head_lines[2].starts_with(|c: char| c.is_ascii_digit()),
            "the elision marker carries no number: {}",
            head_lines[2]
        );

        let tail = TruncationOptions {
            last_lines: Some(3),
            ..Default::default()
        };
        let tail = process_symbol_file(&path, "long_one", symbol_opts(tail, true)).unwrap();
        let tail_lines: Vec<&str> = tail.output.lines().collect();
        assert_eq!(&tail_lines[1..], ["7\t    let d = 4;", "8\t}"]);
    }

    #[test]
    fn symbol_read_of_an_unknown_name_is_exit_1_and_lists_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_source(&dir, "a.rs", SYMBOL_RUST);

        let error = process_symbol_file(
            &path,
            "nope",
            symbol_opts(TruncationOptions::default(), false),
        )
        .unwrap_err();

        assert_eq!(exit_code_of(&error), Some(1));
        let text = error.to_string();
        assert!(
            text.starts_with("no declaration named \"nope\" in "),
            "{text}"
        );
        assert!(
            text.ends_with("declarations: \"first\", \"long_one\", \"last\""),
            "{text}"
        );
    }

    #[test]
    fn symbol_read_of_an_undetected_language_is_exit_3() {
        let dir = tempfile::tempdir().unwrap();
        let unknown = write_source(&dir, "LICENSE", "MIT License\n");
        let opts = symbol_opts(TruncationOptions::default(), false);

        let unknown_error = process_symbol_file(&unknown, "x", opts).unwrap_err();
        assert_eq!(exit_code_of(&unknown_error), Some(3));
    }

    #[test]
    fn symbol_read_of_a_last_markdown_section_keeps_crlf() {
        let dir = tempfile::tempdir().unwrap();
        let section = "## Usage\r\n\r\nRun\r\n";
        let source = format!("# Guide\r\n\r\n{section}");
        let path = write_source(&dir, "guide.md", &source);

        let read = process_symbol_file(
            &path,
            "Usage",
            symbol_opts(TruncationOptions::default(), false),
        )
        .unwrap();

        assert_eq!(read.output.as_bytes(), section.as_bytes());
    }

    #[test]
    fn symbol_read_of_a_tsx_file_finds_a_declaration_after_jsx() {
        let dir = tempfile::tempdir().unwrap();
        let source = "\
function App() {
  return <div className=\"a\">{[1, 2].map((n) => <b key={n}>{n}</b>)}</div>;
}

function Footer() {
  return <footer />;
}
";
        let path = write_source(&dir, "app.tsx", source);

        let read = process_symbol_file(
            &path,
            "Footer",
            symbol_opts(TruncationOptions::default(), false),
        )
        .unwrap();

        assert_eq!(
            read.output,
            "function Footer() {\n  return <footer />;\n}\n"
        );
    }

    #[test]
    #[serial_test::serial]
    fn symbol_read_cache_keeps_inferred_and_explicit_languages_separate() {
        let cache_dir = tempfile::tempdir().unwrap();
        let src_dir = tempfile::tempdir().unwrap();
        let path = write_source(
            &src_dir,
            "a.rs",
            "fn foo() {}\n/*\n\n# foo\nText\n\n# End\n*/\n",
        );
        let opts = ProcessOptions {
            use_cache: true,
            ..symbol_opts(TruncationOptions::default(), false)
        };
        let markdown_opts = ProcessOptions {
            explicit_lang: Some(Language::Markdown),
            ..opts
        };

        // SAFETY: test-only, serial-gated.
        unsafe { std::env::set_var("SKIM_CACHE_DIR", cache_dir.path()) };
        let code = process_symbol_file(&path, "foo", opts);
        let section = process_symbol_file(&path, "foo", markdown_opts);
        unsafe { std::env::remove_var("SKIM_CACHE_DIR") };

        assert_eq!(code.unwrap().output, "fn foo() {}\n");
        assert_eq!(section.unwrap().output, "# foo\nText\n\n");
    }

    /// A warm read is served from the entry the cold read wrote: it prints the
    /// stored stdout and the stored notice, not a fresh read of the source;
    /// another name never reads that entry; and a read that failed leaves
    /// nothing in the cache.
    #[test]
    #[serial_test::serial]
    fn symbol_read_warm_hit_repeats_stdout_and_notice_and_failures_write_nothing() {
        let cache_dir = tempfile::tempdir().unwrap();
        let src_dir = tempfile::tempdir().unwrap();
        let path = write_source(&src_dir, "a.rs", SYMBOL_RUST);
        let nested = format!("# T\n\n{} body\n", ">".repeat(200));
        let markdown = write_source(&src_dir, "notes.md", &nested);
        let opts = ProcessOptions {
            use_cache: true,
            ..symbol_opts(TruncationOptions::default(), false)
        };
        // The first write also makes the stamp of the sweep, which is no entry.
        let cache_entries = || -> Vec<std::path::PathBuf> {
            fs::read_dir(cache_dir.path())
                .unwrap()
                .map(|item| item.unwrap().path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
                .collect()
        };

        // SAFETY: test-only, serial-gated.
        unsafe { std::env::set_var("SKIM_CACHE_DIR", cache_dir.path()) };
        let missing = process_symbol_file(&path, "nope", opts);
        let refused = process_symbol_file(&markdown, "T", opts);
        let after_failures = cache_entries().len();
        let cold = process_symbol_file(&path, "long_one", opts);
        let after_cold = cache_entries().len();
        // Change the stored stdout between the reads: a warm read that equals
        // its cold read would also be a miss, so only the change shows a hit.
        let stored_output = "stored output of long_one\n";
        let entry_path = cache_entries()
            .pop()
            .expect("the cold read wrote one entry");
        let mut entry: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&entry_path).unwrap()).unwrap();
        entry["content"] = serde_json::Value::from(stored_output);
        fs::write(&entry_path, entry.to_string()).unwrap();
        let warm = process_symbol_file(&path, "long_one", opts);
        let other = process_symbol_file(&path, "last", opts);
        unsafe { std::env::remove_var("SKIM_CACHE_DIR") };

        assert!(missing.is_err() && refused.is_err());
        assert_eq!(after_failures, 0, "a failed read must not write an entry");
        let (cold, warm, other) = (cold.unwrap(), warm.unwrap(), other.unwrap());
        assert_eq!(after_cold, 1, "the cold read writes one entry");
        assert_ne!(
            cold.output, stored_output,
            "the stored text must differ from a fresh read"
        );
        assert_eq!(warm.output, stored_output);
        assert_eq!(warm.notice, cold.notice);
        assert_eq!(other.output, "fn last() {}\n");
        assert_ne!(other.output, warm.output);
    }
}
