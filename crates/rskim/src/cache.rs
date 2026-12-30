//! File-based caching layer for transformed output
//!
//! ARCHITECTURE: Cache transformed results by source content.
//! - Cache key: SHA-256 of the schema version, canonical path, source SHA-256, mode, and options
//! - Cache location: $SKIM_CACHE_DIR or ~/.cache/skim/ (platform-specific)
//! - A change to the source bytes, mode, or keyed options produces a different key.
//! - Storage format: JSON with metadata
//!
//! # Cache-directory resolution (PF-002 fix)
//!
//! All skim cache subsystems (parser cache, tee output, default analytics.db)
//! resolve their root through [`cache_root`] / [`cache_root_from`] so that
//! `SKIM_CACHE_DIR` reliably relocates ALL cache state.
//!
//! # Lifecycle: this cache is UNBOUNDED (known gap, not yet addressed)
//!
//! There is no size cap, no TTL and no sweep. Every distinct key writes a new
//! `<sha256>.json` and nothing ever reclaims it. The only reclaim is an
//! explicit `--clear-cache` ([`clear_cache`]); the `fs::remove_file` on the
//! mismatch branch of [`read_cache`] does not reclaim superseded entries.
//! The source digest and mode are part of the key, so a change to either
//! selects a different filename.
//!
//! The key's fan-out has grown, so orphans accrue faster than they used to:
//! `line_numbers` and then `notice_bytes` joined the key, and `notice_bytes`
//! alone takes three distinct values for one file (hook origin, direct, batch)
//! — up to three orphans per edit rather than one. The `--symbol` name joined
//! the key as well, so every distinct symbol name read from a file adds one
//! more orphan per edit, on top of those combinations. The
//! `CACHE_SCHEMA_VERSION` 2 → 3 bump orphaned every warm entry once.
//!
//! Adding a bound is a new cache-lifecycle policy (eviction order, budget,
//! when the sweep runs) and is deliberately **out of scope** here; this note
//! exists so the next reader finds the gap written down rather than by
//! surprise.

use anyhow::Result;
use rskim_core::{Language, Mode};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};

use crate::cascade::TruncationOptions;

pub(crate) mod sweep;

// ============================================================================
// Single-source-of-truth cache-root resolvers (fixes PF-002)
// ============================================================================

/// Resolve the cache root from an explicit override or the platform default.
///
/// Convention (locked — avoids PF-002):
/// - If `override_dir` is `Some(p)` and `p` is non-empty (and not whitespace-only
///   UTF-8), use `p` as-is (caller's explicit override wins; we do NOT append `skim`).
/// - An empty or whitespace-only UTF-8 path is treated as unset.
///   Non-UTF8 `OsStr` paths are never trimmed — they are valid and used as-is.
/// - Otherwise fall back to `dirs::cache_dir().join("skim")`.
///
/// This function is **pure** — it performs no I/O, no mkdir.
pub(crate) fn cache_root_from(override_dir: Option<PathBuf>) -> Option<PathBuf> {
    override_dir
        .filter(|p| {
            if p.as_os_str().is_empty() {
                return false;
            }
            // For valid UTF-8 paths, treat whitespace-only values as unset.
            // Non-UTF-8 paths are preserved unchanged (they are valid filesystem paths).
            match p.to_str() {
                Some(s) => !s.trim().is_empty(),
                None => true, // non-UTF8: valid path, do not reject
            }
        })
        .or_else(|| dirs::cache_dir().map(|c| c.join("skim")))
}

/// The variable that moves the cache folder.
const CACHE_DIR_ENV: &str = "SKIM_CACHE_DIR";

/// Read `SKIM_CACHE_DIR` from the process environment as a `PathBuf`, if set.
///
/// Single env-read entry point shared by [`cache_root`] and
/// [`crate::cmd::hook_log::CacheEnv::from_process`] so the variable name is
/// only referenced in one place (avoids PF-002 drift).
pub(crate) fn read_cache_dir_env() -> Option<PathBuf> {
    std::env::var_os(CACHE_DIR_ENV).map(PathBuf::from)
}

/// Resolve the cache root from the process environment.
///
/// Reads `SKIM_CACHE_DIR` via [`read_cache_dir_env`] and delegates to
/// [`cache_root_from`].
///
/// Single source of truth: `cmd::hook_log::CacheEnv::resolve_cache_dir` delegates
/// to [`cache_root_from`] directly, so the two resolvers cannot drift — there is
/// no "keep in sync" obligation (avoids PF-002).
pub(crate) fn cache_root() -> Option<PathBuf> {
    cache_root_from(read_cache_dir_env())
}

/// Stored state distinguishes an unchanged default view from an absent result.
/// The served name stays text on disk and must pass `Mode::parse` on a read.
#[derive(Debug, Serialize, Deserialize)]
enum BoundState {
    NotFired,
    Fired {
        served_mode: String,
        default_view_chars: usize,
        cut: bool,
    },
}

/// Cache entry with metadata for validation.
#[derive(Debug, Serialize, Deserialize)]
struct CacheEntry {
    /// Original file path (for debugging).
    path: String,
    /// SHA-256 of the source bytes, in lowercase hex.
    source_sha256: String,
    /// Transformation mode.
    mode: String,
    /// Cached transformed output.
    content: String,
    /// Original token count (optional for backward compatibility).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    original_tokens: Option<usize>,
    /// Transformed token count (optional for backward compatibility).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transformed_tokens: Option<usize>,
    /// Served mode after a cascade. A fired bound requires this to agree with
    /// its stored mode. Reads validate both names before they rebuild the notice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effective_mode: Option<String>,
    /// Parse quality tier at transform time: "full", "degraded", or "passthrough".
    ///
    /// Old cache entries without this field deserialize with `None` (backward-compatible).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    parse_tier: Option<String>,
    /// Whether the served view differs from the raw file bytes.
    ///
    /// Written from the authoritative byte comparison in `process_file` so the
    /// cache-hit path in `try_cached_result` does not have to infer it from the
    /// mode (consistency-2: mode-inference is wrong when the ADR-001 guardrail
    /// chose raw bytes).
    ///
    /// `None` on backward-compatible reads of old entries; callers fall back to
    /// mode-inference in that case (`mode != Mode::Full`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    view_differs: Option<bool>,
    /// The stderr notice the read printed beside this stdout.
    ///
    /// A `--symbol` read prints one on every run, warm or cold, so the entry
    /// keeps it. `None` for whole-file reads and for entries written before
    /// this field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    notice: Option<String>,
    /// Required for a budgeted entry, including a bound that did not fire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bound: Option<BoundState>,
}

/// Data returned on a successful cache lookup.
#[derive(Debug)]
pub(crate) struct CacheHit {
    /// Transformed output content.
    pub(crate) content: String,
    /// Original token count (if available).
    pub(crate) original_tokens: Option<usize>,
    /// Transformed token count (if available).
    pub(crate) transformed_tokens: Option<usize>,
    /// Whether the served view differs from the raw file bytes.
    ///
    /// `None` for cache entries written before this field was added — callers
    /// fall back to mode-inference (`mode != Mode::Full`) in that case.
    pub(crate) view_differs: Option<bool>,
    /// The stderr notice stored with the entry (see [`CacheWriteParams::notice`]).
    pub(crate) notice: Option<String>,
    /// Parsed served outcome for a fired character bound. Never cached prose.
    pub(crate) bound: Option<crate::output::BoundNotice>,
    /// The served mode after a cascade, when it differs from the requested
    /// mode. A warm `--tokens` read names it in its notice, as the cold read
    /// did (#681).
    pub(crate) effective_mode: Option<Mode>,
}

/// Everything that identifies a cache entry.
///
/// **One** declaration of that identity, shared by the read side
/// ([`read_cache`]), the write side (embedded in [`CacheWriteParams`]) and the
/// hash itself ([`cache_key`]).  A component added here is in the key on
/// *both* paths or on neither; it cannot be threaded into the write side while
/// the read side keeps hashing the old shape.
///
/// [`cache_key`] is the one place in this module where a silent mistake is
/// unrecoverable: a wrong key does not error, it serves **another
/// invocation's stdout** (see `notice_bytes`).  That is why the identity is a
/// named record rather than a run of positional arguments.
///
/// The caller passes the bytes it transforms. The key and entry use the same
/// digest of those bytes, even if the file changes before the cache write.
pub(crate) struct CacheKeyParams<'a> {
    /// Source file.  Canonicalised into the hash, so two paths naming the same
    /// file share one entry.
    pub(crate) path: &'a Path,
    /// Validated source text from the file read.
    pub(crate) source: &'a str,
    /// The language the read parses with, or `None` when no language is known.
    /// Two reads of one file can use two languages (`--language`, or two links
    /// with different extensions), and their views differ (#668).
    pub(crate) language: Option<Language>,
    /// Transformation mode.
    pub(crate) mode: Mode,
    /// Line, token and default-character limits. Only requested inputs form the key.
    pub(crate) trunc: TruncationOptions,
    /// Whether line numbers were applied.
    ///
    /// Line-numbered and unnumbered outputs are cached separately because they differ.
    pub(crate) line_numbers: bool,
    /// Byte length of the prospective lossy-view marker.
    ///
    /// The ADR-001 guard charges this disclosure against the compressed view, so
    /// two invocations that differ only in rewrite origin or batch-ness can
    /// produce different stdout for the same file. See [`cache_key`] and
    /// `process::view_notice_cache_bytes`, which is the sole producer of this
    /// value on the live path.
    pub(crate) notice_bytes: usize,
    /// The symbol selection, or `None` for a whole-file read.
    pub(crate) symbol: Option<SymbolKey<'a>>,
}

/// The inputs that select lines from a file in a symbol read.
#[derive(Clone, Copy)]
pub(crate) struct SymbolKey<'a> {
    pub(crate) name: &'a str,
    pub(crate) explicit_lang: Option<Language>,
}

/// Parameters for writing a cache entry.
pub(crate) struct CacheWriteParams<'a> {
    /// What identifies this entry — the same record [`read_cache`] takes, so
    /// the two sides cannot describe different entries.
    pub(crate) key: CacheKeyParams<'a>,
    /// Transformed output to cache.
    pub(crate) content: &'a str,
    /// Original token count (if computed).
    pub(crate) original_tokens: Option<usize>,
    /// Transformed token count (if computed).
    pub(crate) transformed_tokens: Option<usize>,
    /// Effective mode after cascade. A fired bound supplies its served mode.
    pub(crate) effective_mode: Option<Mode>,
    /// Parse quality tier: "full", "degraded", or "passthrough" (diagnostic metadata).
    pub(crate) parse_tier: Option<String>,
    /// Whether the served view differs from the raw file bytes.
    ///
    /// Computed from the authoritative byte comparison in `process_file` and stored
    /// here so the cache-hit path in `try_cached_result` gives the same answer as
    /// the cold read without a second comparison (consistency-2).
    pub(crate) view_differs: bool,
    /// The stderr notice this read prints beside the cached stdout, if any.
    ///
    /// A cache hit skips the work that built the notice, so a read whose notice
    /// is unconditional must store it or lose it on the second run.
    pub(crate) notice: Option<&'a str>,
    /// Served outcome of the default bound; `None` stores `NotFired` when budgeted.
    pub(crate) bound: Option<crate::output::BoundNotice>,
}

/// Returns the skim cache directory, creating it with owner-only permissions if it does not
/// yet exist.
///
/// Honors `SKIM_CACHE_DIR` (via [`cache_root`]) so that ALL subsystems that call this
/// function — parser cache, tee output, and the default analytics.db path — relocate
/// consistently when the env var is set. Fixes PF-002.
pub(crate) fn get_cache_dir() -> Result<PathBuf> {
    let cache_dir =
        cache_root().ok_or_else(|| anyhow::anyhow!("Failed to determine cache directory"))?;

    #[cfg(unix)]
    {
        use std::fs::DirBuilder;
        use std::os::unix::fs::DirBuilderExt;

        let mut builder = DirBuilder::new();
        builder.mode(0o700); // rwx------
        builder.recursive(true);
        builder.create(&cache_dir)?;
    }

    #[cfg(not(unix))]
    {
        fs::create_dir_all(&cache_dir)?;
    }

    Ok(cache_dir)
}

/// Cache schema version. Bump it when output bytes or the cache format change.
///
/// This constant is folded into the SHA-256 hash that names every cache file.
/// When this value changes, every existing cache entry silently misses (the
/// old file is at a different hash path) and is re-generated on first access.
/// This guarantees that a warm cache never serves stale bytes after an
/// output-format change in a later phase of the fidelity overhaul.
///
/// v3 (ADR-001 amendment 2026-09-24): the ADR-001 net-savings guard now charges
/// the stderr lossy-view disclosure, so stdout bytes depend on `notice_bytes`
/// as well. Every v2 entry was written by a guard that priced the body only.
/// v4: token-budget cuts with line numbers retain their cut and unnumbered marker.
/// v5: the transform modes parse a `.tsx` file with the TSX grammar, so a v4
/// entry of a `.tsx` file holds the view of the TypeScript grammar.
/// v6: a Markdown file whose nesting estimate reaches the bound prints raw.
/// v7: tree-sitter-md 0.5.4 can change Markdown output. Skim skips all v6 entries.
/// v8: measured cuts account for lone CR line ends.
/// v9: transformed default views end in LF.
/// v10: every guarded transformed view that is not empty ends in LF (#661).
/// v11: entries are keyed by the SHA-256 of the source bytes, not the mtime (#662),
/// and by the language of the read (#668).
/// v12: a `--tokens` step-down charges the guard the notice of the served view
/// (#681), so a v11 entry near the guard threshold can hold other bytes.
/// v13: signatures mode names TypeScript and JavaScript function values and omits
/// callbacks (#679).
/// v14: a step-down serves types over signatures when types keeps more
/// declarations (#683).
/// v15: signatures and types modes keep export on TypeScript and JavaScript declarations (#693).
/// v16: Markdown structure, signatures and types views give each blank separator line
/// its own line-map entry (#717). This changes `-n` numbers, the counts of line-limit
/// markers and of the default-view cut, and adds gap markers in line-limit views.
/// v17: minimal and pseudo keep every comment inside a function, also in a function
/// with no block body and on the first line of a Ruby method (#742). A batch read
/// does not key on the notice size, so a v16 entry can hold the old view.
/// v18: symbol reads include TypeScript and JavaScript function variables inside blocks (#657).
/// v19: symbol reads include Rust declarations inside macro blocks.
const CACHE_SCHEMA_VERSION: u32 = 19;

struct CacheKey {
    hash: String,
    source_sha256: String,
}

/// Hash the entry identity. Return the same source digest for entry validation.
///
/// `line_numbers` is included in the key because line-numbered and unnumbered outputs
/// differ in content and should be cached independently.
///
/// `notice_bytes` is included because the ADR-001 guard now charges the stderr
/// disclosure against the compressed view, and that disclosure's size depends
/// on the rewrite origin (`SKIM_REWRITTEN_FROM`) and on whether the read is part
/// of a batch — **neither of which appears anywhere else in this key**. Without
/// it, `cat foo.d.ts` (rewritten to a `cat`-origin read whose marker costs 110 B)
/// and `skim foo.d.ts --mode=structure` (direct, 76 B) hash identically and serve
/// each other's stdout wherever that 34-byte difference straddles the guard's
/// threshold — a silent correctness bug with no error and no diagnostic.
///
/// A length rather than the text: it is exactly what the guard prices on, it
/// collapses origin, batch-ness and mode into one field, and it makes a future
/// marker-wording edit self-invalidating.
///
/// `char_budget` has a tagged suffix when present. Default and typed-mode
/// reads cannot share an entry. Unbudgeted inputs keep their existing hashes.
/// The served mode and bound state belong in the body, never in this identity.
///
/// `language` is included because one file can be read with two languages,
/// and the views differ (#668). Its name holds no `|`.
///
/// `symbol` is included because a `--symbol` read prints other lines than the
/// whole file and than every other name. It is length-prefixed and placed
/// before the path, so no name can be read as part of another input.
///
/// `CACHE_SCHEMA_VERSION` is included so that any change to the output format
/// (a later phase of the fidelity overhaul) automatically invalidates all warm
/// entries without needing to clear the cache manually.
fn cache_key(p: &CacheKeyParams<'_>) -> Result<CacheKey> {
    let canonical_path = p.path.canonicalize()?;
    let source_sha256 = format!("{:x}", Sha256::digest(p.source.as_bytes()));

    let opt_str = |opt: Option<usize>| opt.map_or("none".to_string(), |n| n.to_string());

    // The length prefix fixes the end of the free-text name. The absolute
    // path cannot start with either tag. Put both tags before the path to
    // keep a file name that spells the trailing fields from sharing a key.
    // Omit the language tag for inferred symbol reads to preserve their keys.
    let symbol_part = p.symbol.map_or_else(String::new, |symbol| {
        let name = symbol.name;
        match symbol.explicit_lang {
            Some(language) => format!(
                "symbol:{}:{name}|language:{}|",
                name.len(),
                language.as_str()
            ),
            None => format!("symbol:{}:{name}|", name.len()),
        }
    });

    // Bound out because inline format args take an identifier, not a field
    // access.
    let mode = p.mode;
    // The tagged suffix names the budget without changing unbudgeted keys,
    // including the length-prefixed symbol family.
    let char_budget = p
        .trunc
        .char_budget
        .map_or_else(String::new, |n| format!("|char_budget:{n}"));
    let hash_input = format!(
        "cache_schema_v{}|{}{}|{}|{:?}|{}|{}|{}|{}|{}|language:{}{char_budget}",
        CACHE_SCHEMA_VERSION,
        symbol_part,
        canonical_path.display(),
        source_sha256,
        mode,
        opt_str(p.trunc.max_lines),
        opt_str(p.trunc.last_lines),
        opt_str(p.trunc.token_budget),
        p.line_numbers as u8,
        p.notice_bytes,
        p.language.map_or("none", Language::as_str),
    );

    Ok(CacheKey {
        hash: format!("{:x}", Sha256::digest(hash_input.as_bytes())),
        source_sha256,
    })
}

/// Read cached output if the source digest and mode match.
///
/// Returns a [`CacheHit`] on cache hit, `None` on miss.
pub(crate) fn read_cache(p: &CacheKeyParams<'_>) -> Option<CacheHit> {
    let CacheKey {
        hash,
        source_sha256,
    } = cache_key(p).ok()?;
    let cache_file = get_cache_dir().ok()?.join(format!("{hash}.json"));

    let cache_content = fs::read_to_string(&cache_file).ok()?;
    let entry: CacheEntry = serde_json::from_str(&cache_content).ok()?;
    // A partial budgeted entry cannot reproduce the cold disclosure. Miss
    // rather than serve bytes without their bound state or a valid mode.
    let effective_mode = match entry.effective_mode.as_deref() {
        Some(name) => Some(Mode::parse(name)?),
        None => None,
    };
    let bound = if p.trunc.char_budget.is_some() {
        match entry.bound? {
            BoundState::NotFired => None,
            BoundState::Fired {
                served_mode,
                default_view_chars,
                cut,
            } => {
                let mode = Mode::parse(&served_mode)?;
                if effective_mode != Some(mode) {
                    return None;
                }
                Some(crate::output::BoundNotice {
                    mode,
                    default_view_chars,
                    cut,
                    shape: crate::output::BoundShape::File,
                })
            }
        }
    } else {
        None
    };

    // Verify the entry metadata even though the key includes both values.
    let mode = p.mode;
    if entry.source_sha256 == source_sha256 && entry.mode == format!("{mode:?}") {
        Some(CacheHit {
            content: entry.content,
            original_tokens: entry.original_tokens,
            transformed_tokens: entry.transformed_tokens,
            view_differs: entry.view_differs,
            notice: entry.notice,
            bound,
            effective_mode,
        })
    } else {
        // Stale entry: best-effort cleanup.
        let _ = fs::remove_file(&cache_file);
        None
    }
}

/// Write transformed output to cache.
///
/// See the module-level **Lifecycle** note: nothing reclaims what this writes.
pub(crate) fn write_cache(params: &CacheWriteParams<'_>) -> Result<()> {
    let CacheKey {
        hash,
        source_sha256,
    } = cache_key(&params.key)?;
    let cache_dir = get_cache_dir()?;
    let cache_file = cache_dir.join(format!("{hash}.json"));

    let mode = params.key.mode;
    let entry = CacheEntry {
        path: params.key.path.display().to_string(),
        source_sha256,
        mode: format!("{mode:?}"),
        content: params.content.to_string(),
        original_tokens: params.original_tokens,
        transformed_tokens: params.transformed_tokens,
        effective_mode: params
            .bound
            .map(|b| b.mode)
            .or(params.effective_mode)
            .map(|m| format!("{m:?}")),
        parse_tier: params.parse_tier.clone(),
        view_differs: Some(params.view_differs),
        notice: params.notice.map(str::to_string),
        bound: params.key.trunc.char_budget.map(|_| {
            params
                .bound
                .map_or(BoundState::NotFired, |bound| BoundState::Fired {
                    served_mode: bound.mode.name().to_string(),
                    default_view_chars: bound.default_view_chars,
                    cut: bound.cut,
                })
        }),
    };

    let json = serde_json::to_string(&entry)?;
    fs::write(&cache_file, json)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&cache_file, fs::Permissions::from_mode(0o600))?;
    }

    // Only a write adds to the cache, so only a write looks for a due sweep.
    sweep::start_if_due(&cache_dir);

    Ok(())
}

/// Length of the file stem of a cache entry: a SHA-256 digest in lowercase hex.
const CACHE_KEY_HEX_LEN: usize = 64;

/// True for the file name skim gives a cache entry: `<sha256 hex>.json`.
///
/// `SKIM_CACHE_DIR` can name any folder, so a `.json` file in it is not
/// necessarily skim's.
fn is_cache_entry_name(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "json")
        && path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(|stem| {
                stem.len() == CACHE_KEY_HEX_LEN
                    && stem.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            })
}

/// Clear the cache entries in the cache directory.
///
/// Removes the entry files inside the cache directory rather than the directory
/// itself. This avoids ENOTEMPTY races when concurrent processes write
/// cache entries during deletion. A file that is not a cache entry stays.
pub(crate) fn clear_cache() -> Result<()> {
    let cache_dir = get_cache_dir()?;

    if cache_dir.exists() {
        for entry in fs::read_dir(&cache_dir)? {
            let entry = entry?;
            let path = entry.path();
            // Only remove cache entries; skip analytics.db and every other file.
            if path.is_file() && is_cache_entry_name(&path) {
                // Best-effort removal; ignore errors from concurrent access.
                let _ = fs::remove_file(&path);
            }
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::NamedTempFile;

    /// Isolate cache writes and restore the prior directory even if a test panics.
    /// Use only in tests with `#[serial_test::serial]`.
    struct TestCacheDir {
        previous: Option<std::ffi::OsString>,
        _dir: tempfile::TempDir,
    }

    impl TestCacheDir {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let previous = std::env::var_os("SKIM_CACHE_DIR");
            // SAFETY: the caller holds the shared serial lock for cache overrides.
            unsafe { std::env::set_var("SKIM_CACHE_DIR", dir.path()) };
            Self {
                previous,
                _dir: dir,
            }
        }
    }

    impl Drop for TestCacheDir {
        fn drop(&mut self) {
            // SAFETY: the shared serial lock is still held when the guard drops.
            unsafe {
                match &self.previous {
                    Some(value) => std::env::set_var("SKIM_CACHE_DIR", value),
                    None => std::env::remove_var("SKIM_CACHE_DIR"),
                }
            }
        }
    }

    /// The common cache identity in these tests: no line numbers, no
    /// disclosure. Tests that vary one of those build on it with `..`, so the
    /// field they are exercising is the only one they name.
    fn key_params(path: &Path, mode: Mode, trunc: TruncationOptions) -> CacheKeyParams<'_> {
        CacheKeyParams {
            path,
            source: "",
            language: None,
            mode,
            trunc,
            line_numbers: false,
            notice_bytes: 0,
            symbol: None,
        }
    }

    /// `clear_cache` removes the entries skim writes and no other file.
    #[test]
    fn test_is_cache_entry_name_matches_only_sha256_hex_json() {
        let key = "0123456789abcdef".repeat(4);
        assert!(is_cache_entry_name(Path::new(&format!("{key}.json"))));
        for name in [
            "notes.json".to_string(),
            format!("{key}.txt"),
            key.clone(),
            format!("{}.json", key.to_uppercase()),
            format!("{}.json", &key[..63]),
            format!("{key}0.json"),
            format!("{}g.json", &key[..63]),
            ".json".to_string(),
        ] {
            assert!(
                !is_cache_entry_name(Path::new(&name)),
                "{name} is not a cache entry"
            );
        }
    }

    // ========================================================================
    // C2: single-source-of-truth contract
    // cache::cache_root() and cmd::resolve_cache_dir() (which delegates to
    // hook_log::CacheEnv::from_process().resolve_cache_dir()) must agree for
    // the SAME env state (avoids PF-002 regression).
    //
    // Note: hook_log is a private module; we access it through the pub(crate)
    // re-export cmd::resolve_cache_dir which already delegates to CacheEnv.
    // ========================================================================

    /// C2: Assert cache::cache_root() == cmd::resolve_cache_dir() for the same env
    /// state, proving single-source-of-truth for cache-dir resolution (PF-002 guard).
    ///
    /// Uses #[serial_test::serial] to prevent env-var mutation races.
    #[test]
    #[serial_test::serial]
    fn test_c2_cache_root_agrees_with_cmd_resolver_no_override() {
        // Safety: serial ensures we are single-threaded when touching env vars.
        // Unset SKIM_CACHE_DIR to test default resolution path.
        // SAFETY: test-only, serial-gated.
        unsafe { std::env::remove_var("SKIM_CACHE_DIR") };

        let from_cache = cache_root();
        // cmd::resolve_cache_dir() delegates to CacheEnv::from_process().resolve_cache_dir()
        let from_cmd = crate::cmd::resolve_cache_dir();

        assert_eq!(
            from_cache, from_cmd,
            "cache_root() and cmd::resolve_cache_dir() must agree \
             (PF-002 regression guard — SKIM_CACHE_DIR unset)"
        );
    }

    /// C2 override path: both resolvers agree when SKIM_CACHE_DIR is set.
    #[test]
    #[serial_test::serial]
    fn test_c2_cache_root_agrees_with_cmd_resolver_with_override() {
        // SAFETY: test-only, serial-gated.
        unsafe { std::env::set_var("SKIM_CACHE_DIR", "/tmp/skim-test-cache-c2") };

        let from_cache = cache_root();
        // cmd::resolve_cache_dir() delegates to CacheEnv::from_process().resolve_cache_dir()
        let from_cmd = crate::cmd::resolve_cache_dir();

        // Restore before any assertion can fail.
        unsafe { std::env::remove_var("SKIM_CACHE_DIR") };

        assert_eq!(
            from_cache, from_cmd,
            "cache_root() and cmd::resolve_cache_dir() must agree \
             (PF-002 regression guard — SKIM_CACHE_DIR set)"
        );

        // Also assert the expected resolved path.
        assert_eq!(
            from_cache,
            Some(std::path::PathBuf::from("/tmp/skim-test-cache-c2")),
            "SKIM_CACHE_DIR should be used as-is (no 'skim' suffix appended)"
        );
    }

    /// B7: empty SKIM_CACHE_DIR is treated as unset — falls back to platform default.
    #[test]
    #[serial_test::serial]
    fn test_b7_empty_skim_cache_dir_treated_as_unset() {
        // SAFETY: test-only, serial-gated.
        unsafe { std::env::set_var("SKIM_CACHE_DIR", "") };
        let with_empty = cache_root();
        unsafe { std::env::remove_var("SKIM_CACHE_DIR") };
        let without = cache_root();

        assert_eq!(
            with_empty, without,
            "Empty SKIM_CACHE_DIR must fall back to platform default (B7)"
        );
        // Both should resolve to the platform default (~/.cache/skim).
        assert!(
            with_empty.is_some(),
            "Platform default must be available (dirs::cache_dir works)"
        );
    }

    /// B5: neither SKIM_CACHE_DIR nor SKIM_ANALYTICS_DB set => default path unchanged.
    #[test]
    #[serial_test::serial]
    fn test_b5_default_path_uses_platform_cache_dir() {
        // SAFETY: test-only, serial-gated.
        unsafe { std::env::remove_var("SKIM_CACHE_DIR") };

        let root = cache_root();
        let expected = dirs::cache_dir().map(|c| c.join("skim"));
        assert_eq!(
            root, expected,
            "Default cache root must be ~/.cache/skim (B5)"
        );
    }

    #[test]
    fn test_cache_key_generation() {
        let temp_file = NamedTempFile::new().unwrap();
        let path = temp_file.path();

        let default_trunc = TruncationOptions::default();

        // Same inputs should produce same key
        let key1 = cache_key(&key_params(path, Mode::Structure, default_trunc))
            .unwrap()
            .hash;
        let key2 = cache_key(&key_params(path, Mode::Structure, default_trunc))
            .unwrap()
            .hash;
        assert_eq!(key1, key2);

        // Different mode should produce different key
        let key3 = cache_key(&key_params(path, Mode::Signatures, default_trunc))
            .unwrap()
            .hash;
        assert_ne!(key1, key3);

        // Different max_lines should produce different key
        let trunc_max = TruncationOptions {
            max_lines: Some(50),
            ..Default::default()
        };
        let key4 = cache_key(&key_params(path, Mode::Structure, trunc_max))
            .unwrap()
            .hash;
        assert_ne!(key1, key4);

        // Same max_lines should produce same key
        let key5 = cache_key(&key_params(path, Mode::Structure, trunc_max))
            .unwrap()
            .hash;
        assert_eq!(key4, key5);

        // Different token_budget should produce different key
        let trunc_budget = TruncationOptions {
            token_budget: Some(500),
            ..Default::default()
        };
        let key6 = cache_key(&key_params(path, Mode::Structure, trunc_budget))
            .unwrap()
            .hash;
        assert_ne!(key1, key6);

        // Same token_budget should produce same key
        let key7 = cache_key(&key_params(path, Mode::Structure, trunc_budget))
            .unwrap()
            .hash;
        assert_eq!(key6, key7);

        // Different max_lines + token_budget combination
        let trunc_both = TruncationOptions {
            max_lines: Some(50),
            token_budget: Some(500),
            ..Default::default()
        };
        let key8 = cache_key(&key_params(path, Mode::Structure, trunc_both))
            .unwrap()
            .hash;
        assert_ne!(key4, key8);
        assert_ne!(key6, key8);

        // Different last_lines should produce different key
        let trunc_last = TruncationOptions {
            last_lines: Some(10),
            ..Default::default()
        };
        let key9 = cache_key(&key_params(path, Mode::Structure, trunc_last))
            .unwrap()
            .hash;
        assert_ne!(key1, key9);

        // Same last_lines should produce same key
        let key10 = cache_key(&key_params(path, Mode::Structure, trunc_last))
            .unwrap()
            .hash;
        assert_eq!(key9, key10);

        // Different line_numbers should produce different key
        let key11 = cache_key(&CacheKeyParams {
            line_numbers: true,
            ..key_params(path, Mode::Structure, default_trunc)
        })
        .unwrap()
        .hash;
        assert_ne!(key1, key11);
    }

    #[test]
    fn test_cache_key_separates_languages_of_one_file() {
        let source = NamedTempFile::new().unwrap();
        let path = source.path();
        let key = |language| {
            cache_key(&CacheKeyParams {
                source: "def f(x): return x\n",
                language,
                ..key_params(path, Mode::Signatures, TruncationOptions::default())
            })
            .unwrap()
            .hash
        };
        let rust = key(Some(Language::Rust));
        assert_ne!(rust, key(Some(Language::Python)));
        assert_ne!(rust, key(None));
        assert_eq!(rust, key(Some(Language::Rust)));
    }
    #[test]
    fn character_budget_separates_default_explicit_and_different_limits() {
        let source = NamedTempFile::new().unwrap();
        let path = source.path();
        let key = |char_budget| {
            cache_key(&key_params(
                path,
                Mode::Structure,
                TruncationOptions {
                    char_budget,
                    ..Default::default()
                },
            ))
            .unwrap()
            .hash
        };
        assert_ne!(key(Some(29000)), key(None));
        assert_ne!(key(Some(29000)), key(Some(28000)));
        assert_eq!(key(Some(29000)), key(Some(29000)));
    }

    #[test]
    #[serial_test::serial]
    fn test_cache_read_write() {
        let _cache_dir = TestCacheDir::new();
        let temp_file = NamedTempFile::new().unwrap();
        let path = temp_file.path().to_path_buf();
        let default_trunc = TruncationOptions::default();

        // Initially no cache
        assert!(read_cache(&key_params(&path, Mode::Structure, default_trunc)).is_none());

        // Write to cache with token counts
        let content = "transformed output";
        write_cache(&CacheWriteParams {
            key: key_params(&path, Mode::Structure, default_trunc),
            content,
            original_tokens: Some(100),
            transformed_tokens: Some(50),
            effective_mode: None,
            parse_tier: None,
            view_differs: false,
            notice: None,
            bound: None,
        })
        .unwrap();

        // Read from cache
        let hit = read_cache(&key_params(&path, Mode::Structure, default_trunc)).unwrap();
        assert_eq!(hit.content, content);
        assert_eq!(hit.original_tokens, Some(100));
        assert_eq!(hit.transformed_tokens, Some(50));

        // Different mode should not find cache
        assert!(read_cache(&key_params(&path, Mode::Signatures, default_trunc)).is_none());

        // Different max_lines should not find cache
        let trunc_max = TruncationOptions {
            max_lines: Some(50),
            ..Default::default()
        };
        assert!(read_cache(&key_params(&path, Mode::Structure, trunc_max)).is_none());

        // Different last_lines should not find cache
        let trunc_last = TruncationOptions {
            last_lines: Some(10),
            ..Default::default()
        };
        assert!(read_cache(&key_params(&path, Mode::Structure, trunc_last)).is_none());

        // Different token_budget should not find cache
        let trunc_budget = TruncationOptions {
            token_budget: Some(500),
            ..Default::default()
        };
        assert!(read_cache(&key_params(&path, Mode::Structure, trunc_budget)).is_none());
    }

    #[test]
    #[serial_test::serial]
    fn test_cache_read_write_with_token_budget() {
        let _cache_dir = TestCacheDir::new();
        let temp_file = NamedTempFile::new().unwrap();
        let path = temp_file.path().to_path_buf();

        let trunc = TruncationOptions {
            token_budget: Some(500),
            ..Default::default()
        };

        // No cache initially
        assert!(read_cache(&key_params(&path, Mode::Structure, trunc)).is_none());

        // Write with token_budget
        write_cache(&CacheWriteParams {
            key: key_params(&path, Mode::Structure, trunc),
            content: "budget-transformed output",
            original_tokens: Some(200),
            transformed_tokens: Some(80),
            effective_mode: None,
            parse_tier: None,
            view_differs: false,
            notice: None,
            bound: None,
        })
        .unwrap();

        // Read with same token_budget succeeds
        let hit = read_cache(&key_params(&path, Mode::Structure, trunc)).unwrap();
        assert_eq!(hit.content, "budget-transformed output");
        assert_eq!(hit.original_tokens, Some(200));
        assert_eq!(hit.transformed_tokens, Some(80));

        // Read without token_budget misses (different cache key)
        let default_trunc = TruncationOptions::default();
        assert!(read_cache(&key_params(&path, Mode::Structure, default_trunc)).is_none());

        // Read with different token_budget misses
        let trunc_1000 = TruncationOptions {
            token_budget: Some(1000),
            ..Default::default()
        };
        assert!(read_cache(&key_params(&path, Mode::Structure, trunc_1000)).is_none());

        // Read with same budget + different mode misses
        assert!(read_cache(&key_params(&path, Mode::Signatures, trunc)).is_none());
    }

    #[test]
    #[serial_test::serial]
    fn budgeted_cache_rejects_missing_bound_state_and_invalid_served_modes() {
        let cache_dir = tempfile::tempdir().unwrap();
        let old_cache_dir = std::env::var_os("SKIM_CACHE_DIR");
        // SAFETY: this serial test uses its own cache directory.
        unsafe { std::env::set_var("SKIM_CACHE_DIR", cache_dir.path()) };
        assert_eq!(
            get_cache_dir().unwrap(),
            cache_dir.path(),
            "cache writes must stay in this test's own directory"
        );
        let source = NamedTempFile::new().unwrap();
        let path = source.path();
        let trunc = TruncationOptions {
            char_budget: Some(crate::output::MAX_STDOUT_CHARS),
            ..Default::default()
        };
        let key = || key_params(path, Mode::Structure, trunc);
        write_cache(&CacheWriteParams {
            key: key(),
            content: "bounded output",
            original_tokens: None,
            transformed_tokens: None,
            effective_mode: Some(Mode::Signatures),
            parse_tier: None,
            view_differs: true,
            notice: None,
            bound: None,
        })
        .unwrap();
        let hash = cache_key(&key()).unwrap().hash;
        let entry_path = get_cache_dir().unwrap().join(format!("{hash}.json"));
        let mut entry: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&entry_path).unwrap()).unwrap();
        entry.as_object_mut().unwrap().remove("bound");
        fs::write(&entry_path, serde_json::to_vec(&entry).unwrap()).unwrap();
        assert!(
            read_cache(&key()).is_none(),
            "a bound with no stored state must miss"
        );

        entry["bound"] = serde_json::json!({"Fired": {
            "served_mode": "signatures", "default_view_chars": 34001, "cut": false,
        }});
        fs::write(&entry_path, serde_json::to_vec(&entry).unwrap()).unwrap();
        assert!(read_cache(&key()).is_some(), "valid stored state must hit");
        for field in ["served_mode", "effective_mode"] {
            let mut invalid = entry.clone();
            if field == "served_mode" {
                invalid["bound"]["Fired"][field] = serde_json::json!("not-a-mode");
            } else {
                invalid[field] = serde_json::json!("not-a-mode");
            }
            fs::write(&entry_path, serde_json::to_vec(&invalid).unwrap()).unwrap();
            assert!(read_cache(&key()).is_none(), "invalid {field} must miss");
        }
        // SAFETY: this serial test restores the prior environment value.
        unsafe {
            match old_cache_dir {
                Some(value) => std::env::set_var("SKIM_CACHE_DIR", value),
                None => std::env::remove_var("SKIM_CACHE_DIR"),
            }
        }
    }

    #[test]
    #[serial_test::serial]
    fn test_cache_stores_effective_mode() {
        let _cache_dir = TestCacheDir::new();
        let temp_file = NamedTempFile::new().unwrap();
        let path = temp_file.path().to_path_buf();

        let trunc = TruncationOptions {
            token_budget: Some(100),
            ..Default::default()
        };

        // Write with effective_mode set (simulates cascade escalation)
        write_cache(&CacheWriteParams {
            key: key_params(&path, Mode::Structure, trunc),
            content: "escalated output",
            original_tokens: Some(150),
            transformed_tokens: Some(60),
            effective_mode: Some(Mode::Signatures),
            parse_tier: None,
            view_differs: true,
            notice: None,
            bound: None,
        })
        .unwrap();

        // Read back succeeds, and the hit carries the served mode (#681)
        let hit = read_cache(&key_params(&path, Mode::Structure, trunc)).unwrap();
        assert_eq!(hit.content, "escalated output");
        assert_eq!(hit.effective_mode, Some(Mode::Signatures));
        assert_eq!(hit.original_tokens, Some(150));
        assert_eq!(hit.transformed_tokens, Some(60));

        // Verify the effective_mode field was serialized in the raw JSON
        let key = cache_key(&key_params(&path, Mode::Structure, trunc))
            .unwrap()
            .hash;
        let cache_file = get_cache_dir().unwrap().join(format!("{key}.json"));
        let raw_json = fs::read_to_string(&cache_file).unwrap();
        let raw: serde_json::Value = serde_json::from_str(&raw_json).unwrap();
        assert_eq!(
            raw["effective_mode"].as_str(),
            Some("Signatures"),
            "effective_mode should be serialized in cache entry JSON"
        );
    }

    #[test]
    #[serial_test::serial]
    fn test_cache_invalidation_on_content_change() {
        use std::time::{Duration, SystemTime};

        let _cache_dir = TestCacheDir::new();
        let temp_file = NamedTempFile::new().unwrap();
        let path = temp_file.path();
        fn key<'a>(path: &'a Path, source: &'a str) -> CacheKeyParams<'a> {
            CacheKeyParams {
                source,
                ..key_params(path, Mode::Structure, TruncationOptions::default())
            }
        }
        let original = "fn value() -> u32 { 1 }";
        fs::write(path, original).unwrap();
        let modified = || fs::metadata(path).unwrap().modified().unwrap();
        let set_modified = |time: SystemTime| {
            fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(time)
                .unwrap();
        };
        let mtime = modified();
        let read = || fs::read_to_string(path).unwrap();
        let snapshot = read();
        let original_key = cache_key(&key(path, &snapshot)).unwrap().hash;
        for updated in ["fn value() -> u32 { 20 }", "fn value() -> u32 { 2 }"] {
            fs::write(path, updated).unwrap();
            set_modified(mtime);
            assert_eq!(modified(), mtime);

            // Simulate an edit between the source read and the cache write.
            write_cache(&CacheWriteParams {
                key: key(path, &snapshot),
                content: "cached view",
                original_tokens: None,
                transformed_tokens: None,
                effective_mode: None,
                parse_tier: None,
                view_differs: true,
                notice: None,
                bound: None,
            })
            .unwrap();
            let updated = read();
            assert_ne!(cache_key(&key(path, &updated)).unwrap().hash, original_key);
            assert!(read_cache(&key(path, &updated)).is_none());
        }

        fs::write(path, original).unwrap();
        set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000));
        let unchanged = read();
        assert_eq!(
            cache_key(&key(path, &unchanged)).unwrap().hash,
            original_key
        );
        assert_eq!(
            read_cache(&key(path, &unchanged)).unwrap().content,
            "cached view"
        );
    }

    /// A1: CACHE_SCHEMA_VERSION is folded into the hash key.
    ///
    /// Proof strategy: compare the production key (which includes
    /// `cache_schema_v{N}|...`) against a key computed from the same inputs
    /// but WITHOUT any version prefix (the pre-A1 baseline).  They must
    /// differ, which means bumping CACHE_SCHEMA_VERSION always produces a
    /// different filename and automatically invalidates any warm entry written
    /// by an older build.
    ///
    /// If this test ever fails, `hash_input` no longer includes the schema
    /// version and the safety guarantee is broken — a format change in a
    /// later phase of the fidelity overhaul could serve stale cached bytes.
    #[test]
    fn test_schema_version_in_cache_key() {
        use sha2::{Digest, Sha256};

        let temp_file = NamedTempFile::new().unwrap();
        let path = temp_file.path();
        let trunc = TruncationOptions::default();

        // Production key — uses `cache_schema_v{CACHE_SCHEMA_VERSION}|...`
        let key_production = cache_key(&key_params(path, Mode::Structure, trunc))
            .unwrap()
            .hash;

        assert_eq!(
            CACHE_SCHEMA_VERSION, 19,
            "symbol reads that include Rust items in macro blocks require cache schema 19"
        );

        // Simulate the pre-A1 hash: same inputs, NO version prefix.
        // If `key_production == key_legacy`, CACHE_SCHEMA_VERSION is absent
        // from hash_input and the invalidation guarantee is broken.
        let canonical = path.canonicalize().unwrap();
        let source_sha256 = format!("{:x}", Sha256::digest(b""));
        let legacy_input = format!(
            "{}|{}|{:?}|none|none|none|0|0",
            canonical.display(),
            source_sha256,
            Mode::Structure,
        );
        let mut hasher = Sha256::new();
        hasher.update(legacy_input.as_bytes());
        let key_legacy = format!("{:x}", hasher.finalize());

        assert_ne!(
            key_production, key_legacy,
            "CACHE_SCHEMA_VERSION must be included in hash_input. \
             Without it, output-format changes in later phases cannot \
             invalidate warm cache entries. \
             Bump CACHE_SCHEMA_VERSION in the same commit that changes \
             what transform() emits."
        );
    }

    #[test]
    #[serial_test::serial]
    fn test_schema_version_18_symbol_entry_is_not_served() {
        let _cache_dir = TestCacheDir::new();
        let file = NamedTempFile::new().unwrap();
        let params = CacheWriteParams {
            key: CacheKeyParams {
                source: "fn old_view() {}\n",
                language: Some(Language::Rust),
                symbol: Some(SymbolKey {
                    name: "old_view",
                    explicit_lang: None,
                }),
                ..key_params(file.path(), Mode::Full, TruncationOptions::default())
            },
            content: "fn old_view() {}\n",
            original_tokens: None,
            transformed_tokens: None,
            effective_mode: None,
            parse_tier: None,
            view_differs: true,
            notice: Some("[skim] --symbol \"old_view\": cached notice"),
            bound: None,
        };
        write_cache(&params).unwrap();
        assert_eq!(read_cache(&params.key).unwrap().content, params.content);

        let dir = get_cache_dir().unwrap();
        let key = cache_key(&params.key).unwrap();
        let legacy_input = format!(
            "cache_schema_v18|symbol:8:old_view|{}|{}|Full|none|none|none|0|0|language:rust",
            file.path().canonicalize().unwrap().display(),
            key.source_sha256,
        );
        let legacy_hash = Sha256::digest(legacy_input.as_bytes());
        fs::rename(
            dir.join(format!("{}.json", key.hash)),
            dir.join(format!("{legacy_hash:x}.json")),
        )
        .unwrap();

        assert!(read_cache(&params.key).is_none(), "schema 18 must miss");
    }

    /// The hook-rewritten read and the hand-typed read of the SAME file must
    /// not share a cache entry.
    ///
    /// `cat foo.d.ts` is rewritten to a `cat`-origin `skim foo.d.ts --mode=structure`;
    /// `skim foo.d.ts --mode=structure` is that same command minus the origin tag.
    /// Path, source content, mode, truncation options and `line_numbers` are identical,
    /// so before `notice_bytes` joined the key the two hashed to the SAME file
    /// name.
    ///
    /// That was harmless only while the two produced identical stdout. The
    /// ADR-001 guard now charges the stderr disclosure, and the two markers
    /// cost different amounts (110 B with the origin, 76 B without), so a file
    /// whose saving falls between them is legitimately COMPRESSED for one
    /// invocation and served RAW for the other. A shared key hands one
    /// invocation the other's stdout, with no error and no diagnostic.
    ///
    /// RED before the `notice_bytes` field: all three keys are equal.
    #[test]
    fn test_cache_key_separates_hook_origin_from_direct_and_batch() {
        let temp_file = NamedTempFile::new().unwrap();
        let path = temp_file.path();
        let trunc = TruncationOptions::default();

        // The two markers `process.rs` would emit for these two invocations.
        let origin_notice = crate::output::lossy_view_marker(Some("cat"), "structure", 1, 1)
            .expect("differing=1 must produce a marker");
        let direct_notice = crate::output::lossy_view_marker(None, "structure", 1, 1)
            .expect("differing=1 must produce a marker");
        assert_ne!(
            origin_notice.len(),
            direct_notice.len(),
            "precondition: the two invocations must cost the guard different \
             amounts, or there is nothing for the key to separate"
        );

        let orig_len = origin_notice.len();
        let dir_len = direct_notice.len();
        let key_origin = cache_key(&CacheKeyParams {
            notice_bytes: orig_len,
            ..key_params(path, Mode::Structure, trunc)
        })
        .unwrap()
        .hash;
        let key_direct = cache_key(&CacheKeyParams {
            notice_bytes: dir_len,
            ..key_params(path, Mode::Structure, trunc)
        })
        .unwrap()
        .hash;
        // A batch read of the same file is charged nothing (one aggregate
        // marker covers the whole run), so it is a third distinct verdict.
        let key_batch = cache_key(&key_params(path, Mode::Structure, trunc))
            .unwrap()
            .hash;

        assert_ne!(
            key_origin, key_direct,
            "`cat foo.d.ts` and `skim foo.d.ts --mode=structure` must not share a \
             cache entry — the guard charges them different disclosures, so \
             they can produce different stdout for identical input"
        );
        assert_ne!(
            key_batch, key_direct,
            "a batch read pays no marginal disclosure and must key separately"
        );
        assert_ne!(
            key_batch, key_origin,
            "a batch read pays no marginal disclosure and must key separately"
        );
    }

    /// A warm `--symbol` read must print the same stderr notice as the cold read
    /// that wrote it, and a notice never crosses to another name or to a
    /// whole-file read. Entries written without a notice read back as `None`.
    #[test]
    #[serial_test::serial]
    fn test_symbol_notice_round_trips_and_stays_with_its_symbol() {
        let cache_dir = tempfile::tempdir().unwrap();
        let temp_file = NamedTempFile::new().unwrap();
        let path = temp_file.path();
        let trunc = TruncationOptions::default();
        let for_symbol = |symbol: Option<&'static str>| CacheKeyParams {
            symbol: symbol.map(|name| SymbolKey {
                name,
                explicit_lang: None,
            }),
            ..key_params(path, Mode::Full, trunc)
        };

        // SAFETY: test-only, serial-gated.
        unsafe { std::env::set_var("SKIM_CACHE_DIR", cache_dir.path()) };
        let written = write_cache(&CacheWriteParams {
            key: for_symbol(Some("a")),
            content: "fn a() {}\n",
            original_tokens: None,
            transformed_tokens: None,
            effective_mode: None,
            parse_tier: None,
            view_differs: true,
            notice: Some("[skim] --symbol \"a\": lines 1-1 of 2 shown"),
            bound: None,
        });
        let plain_written = write_cache(&CacheWriteParams {
            key: for_symbol(None),
            content: "fn a() {}\nfn b() {}\n",
            original_tokens: None,
            transformed_tokens: None,
            effective_mode: None,
            parse_tier: None,
            view_differs: false,
            notice: None,
            bound: None,
        });
        let hit_a = read_cache(&for_symbol(Some("a")));
        let hit_b = read_cache(&for_symbol(Some("b")));
        let hit_plain = read_cache(&for_symbol(None));
        unsafe { std::env::remove_var("SKIM_CACHE_DIR") };

        written.unwrap();
        plain_written.unwrap();
        let hit_a = hit_a.expect("the symbol the entry was written for must hit");
        assert_eq!(hit_a.content, "fn a() {}\n");
        assert_eq!(
            hit_a.notice.as_deref(),
            Some("[skim] --symbol \"a\": lines 1-1 of 2 shown")
        );
        assert!(hit_b.is_none(), "another symbol must miss");
        let hit_plain = hit_plain.expect("the whole-file entry must hit");
        assert_eq!(hit_plain.content, "fn a() {}\nfn b() {}\n");
        assert_eq!(hit_plain.notice, None);
    }

    /// A whole-file read and `--symbol` reads of one file print different
    /// stdout, so none of them may share an entry. The names `a`, `a::b` and
    /// `ab` are the shapes a naive `format!("{a}{b}")` join would run together.
    #[test]
    fn test_cache_key_separates_symbol_reads() {
        let temp_file = NamedTempFile::new().unwrap();
        let path = temp_file.path();
        let key_of = |symbol: Option<SymbolKey<'_>>| {
            cache_key(&CacheKeyParams {
                symbol,
                ..key_params(path, Mode::Full, TruncationOptions::default())
            })
            .unwrap()
            .hash
        };
        let symbol = |name, explicit_lang| {
            Some(SymbolKey {
                name,
                explicit_lang,
            })
        };
        let keys = [
            key_of(None),
            key_of(symbol("a", None)),
            key_of(symbol("b", None)),
            key_of(symbol("a::b", None)),
            key_of(symbol("ab", None)),
            key_of(symbol("", None)),
            key_of(symbol("a", Some(Language::Rust))),
            key_of(symbol("a", Some(Language::Markdown))),
            key_of(symbol("a|language:markdown", None)),
        ];
        for (i, left) in keys.iter().enumerate() {
            for (j, right) in keys.iter().enumerate().skip(i + 1) {
                assert_ne!(left, right, "keys {i} and {j} must differ");
            }
        }
        let canonical = path.canonicalize().unwrap();
        let source_sha256 = format!("{:x}", Sha256::digest(b""));
        for (language, segment) in [(None, ""), (Some(Language::Markdown), "language:markdown|")] {
            let input = format!(
                "cache_schema_v{CACHE_SCHEMA_VERSION}|symbol:2:é|{segment}{}|{source_sha256}|Full|none|none|none|0|0|language:none",
                canonical.display(),
            );
            assert_eq!(
                key_of(symbol("é", language)),
                format!("{:x}", Sha256::digest(input.as_bytes())),
            );
        }
    }

    /// A whole-file key has no symbol prefix.
    #[test]
    fn test_cache_key_without_symbol_has_no_prefix() {
        let temp_file = NamedTempFile::new().unwrap();
        let path = temp_file.path();
        let source_sha256 = format!("{:x}", Sha256::digest(b""));
        let canonical = path.canonicalize().unwrap();
        let sha = |input: &str| {
            let mut hasher = Sha256::new();
            hasher.update(input.as_bytes());
            format!("{:x}", hasher.finalize())
        };

        let plain = cache_key(&key_params(
            path,
            Mode::Structure,
            TruncationOptions::default(),
        ))
        .unwrap()
        .hash;
        assert_eq!(
            plain,
            sha(&format!(
                "cache_schema_v{CACHE_SCHEMA_VERSION}|{}|{source_sha256}|Structure|none|none|none|0|0|language:none",
                canonical.display()
            ))
        );

        let busy = cache_key(&CacheKeyParams {
            line_numbers: true,
            notice_bytes: 162,
            ..key_params(
                path,
                Mode::Pseudo,
                TruncationOptions {
                    max_lines: Some(50),
                    last_lines: None,
                    token_budget: Some(500),
                    char_budget: None,
                },
            )
        })
        .unwrap()
        .hash;
        assert_eq!(
            busy,
            sha(&format!(
                "cache_schema_v{CACHE_SCHEMA_VERSION}|{}|{source_sha256}|Pseudo|50|none|500|1|162|language:none",
                canonical.display()
            ))
        );
    }

    /// A `--symbol` read must not share a key with a whole-file read of a
    /// different file whose NAME spells the end of the symbol read's hash input.
    ///
    /// The name is free text, so appended to the end of the input it can be
    /// made to read as the trailing numeric fields of another path's input.
    /// Both inputs below are the same string when the symbol is appended.
    #[test]
    fn test_cache_key_symbol_cannot_collide_with_a_file_name_that_spells_it() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("f.rs");
        let symbol_source = "fn foo() {}\n";
        let path_source = "fn bar() {}\n";
        fs::write(&plain, symbol_source).unwrap();

        let symbol_digest = format!("{:x}", Sha256::digest(symbol_source.as_bytes()));
        let path_digest = format!("{:x}", Sha256::digest(path_source.as_bytes()));
        let symbol = format!("foo|{path_digest}|Full|none|none|none|0|0");
        let spelled = dir.path().join(format!(
            "f.rs|{symbol_digest}|Full|none|none|none|0|0|symbol:{}:foo",
            symbol.len()
        ));
        fs::write(&spelled, path_source).unwrap();

        let trunc = TruncationOptions::default();
        let symbol_key = cache_key(&CacheKeyParams {
            source: symbol_source,
            symbol: Some(SymbolKey {
                name: &symbol,
                explicit_lang: None,
            }),
            ..key_params(&plain, Mode::Full, trunc)
        })
        .unwrap()
        .hash;
        let path_key = cache_key(&CacheKeyParams {
            source: path_source,
            ..key_params(&spelled, Mode::Full, trunc)
        })
        .unwrap()
        .hash;

        assert_ne!(
            symbol_key, path_key,
            "a symbol read and a whole-file read of a look-alike file name must not share an entry"
        );
    }
}
