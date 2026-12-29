//! Ground-truth predicates and in-process baselines for the search
//! scoreboard (#203).
//!
//! Deliberately independent of skim's code: nothing here imports a skim crate
//! or a skim tokenizer. Where a rule must agree with skim (the `-w` rule, the
//! `-t` type table, the `-g` glob rules), this module carries its
//! own copy, so a change on skim's side shows up as a scoreboard diff instead
//! of silently flowing through.
//!
//! Everything here is pure: callers pass `(path, text)` pairs, typically from
//! [`crate::scoreboard::universe::TextUniverse::files`].

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::path::Path;

use regex::{Regex, RegexBuilder};

use rskim_oracle::imports::{
    CycleReport, ImportEdge, MAX_GROUP_NODES, cycle_groups, extract_specifiers,
};
use rskim_oracle::structural::{LangClass, OracleLang, OracleScratch, classify};

/// Import evidence from the pinned text, not from the reported parse counts or groups.
pub(super) struct CycleOracle<'a> {
    pub paths: Vec<&'a str>,
    pub edges: Vec<ImportEdge>,
    pub report: CycleReport,
}

/// Apply the census scope and per-file limit. Keep capped text candidates for
/// first-hit probes, but never let them become endpoints or expose a fallback.
pub(super) fn cycle_oracle<'a>(
    files: impl Iterator<Item = (&'a str, &'a str)>,
) -> anyhow::Result<CycleOracle<'a>> {
    use anyhow::Context;
    use std::collections::BTreeMap;

    const FILE_BYTES: usize = 1024 * 1024;
    let scope = |path| match classify(path) {
        LangClass::Oracle(
            lang @ (OracleLang::JavaScript
            | OracleLang::TypeScript
            | OracleLang::Tsx
            | OracleLang::Python),
        ) => Some(lang),
        _ => None,
    };
    let candidates: Vec<_> = files
        .filter_map(|(path, source)| scope(path).map(|lang| (path, source, lang)))
        .collect();
    let names: Vec<_> = candidates.iter().map(|&(path, _, _)| path).collect();
    let by_path: BTreeMap<_, _> = names
        .iter()
        .copied()
        .enumerate()
        .map(|(i, path)| (path, i))
        .collect();
    let mut paths = Vec::new();
    let mut dense = vec![None; candidates.len()];
    for (slot, &(path, source, _)) in candidates.iter().enumerate() {
        if source.len() <= FILE_BYTES {
            anyhow::ensure!(
                paths.len() < MAX_GROUP_NODES,
                "cycles oracle exceeds {MAX_GROUP_NODES} parsed files"
            );
            dense[slot] = Some(paths.len());
            paths.push(path);
        }
    }
    let mut scratch = OracleScratch::new();
    let mut edges = Vec::new();
    for (slot, &(path, source, lang)) in candidates.iter().enumerate() {
        let Some(from) = dense[slot] else { continue };
        let imports = extract_specifiers(lang, &mut scratch, source)
            .with_context(|| format!("cycles specifier oracle on {path:?}"))?;
        for edge in imports.resolve(slot, &names, &by_path) {
            let same_family =
                (candidates[edge.to].2 == OracleLang::Python) == (lang == OracleLang::Python);
            if same_family && let Some(to) = dense[edge.to] {
                edges.push(ImportEdge { from, to, ..edge });
            }
        }
    }
    let report = cycle_groups(paths.len(), &edges)?;
    Ok(CycleOracle {
        paths,
        edges,
        report,
    })
}

// ============================================================================
// Query model
// ============================================================================

/// The words that do not count in a list of words. A copy of `COMMON_WORDS` in
/// `crates/rskim/src/cmd/search/roles.rs`.
const COMMON_WORDS: &str = "a an the is are was were be been do does did can could will would should \
    has have had how what when where which who why it its this that these those and or but if so \
    of in on at by for from to with into as i me my we our you your they their there here";

/// The most words of a list that count. A copy of `MAX_WORDS` in
/// `crates/rskim/src/cmd/search/rank.rs`.
const MAX_COUNTED_WORDS: usize = 16;

/// A word-set ground-truth query: every counted word occurs as a substring
/// somewhere in the file, optionally restricted to one file type. Non-empty by
/// construction: [`LexicalQuery::new`] refuses a query that would match
/// vacuously.
///
/// The words are those of `skim search` with no case, boundary or pattern
/// flag:
///
/// - ASCII whitespace separates the typed words. The first copy of each stays.
/// - One typed word is exact: the case matters.
/// - A list ignores case. Words that differ only in ASCII case are one word.
///   The `COMMON_WORDS` do not count, unless fewer than two words would remain.
///
/// This is a copy of `query_shape` and `counted_word_query` in
/// `crates/rskim/src/cmd/search/args.rs` and of `definition_words` in
/// `crates/rskim/src/cmd/search/roles.rs`.
#[derive(Debug, Clone)]
pub struct LexicalQuery {
    raw: String,
    /// The distinct words as typed.
    typed: Vec<String>,
    /// One finder for each counted word.
    counted: Vec<Finder>,
    lang: Option<LangFilter>,
}

impl LexicalQuery {
    /// Parse `query`, optionally restricted to `lang`.
    ///
    /// # Errors
    ///
    /// The query has no word, or a list has more than `MAX_COUNTED_WORDS`
    /// counted words.
    pub fn new(query: &str, lang: Option<LangFilter>) -> anyhow::Result<Self> {
        let mut seen = BTreeSet::new();
        let typed: Vec<String> = query
            .split_ascii_whitespace()
            .filter(|word| seen.insert(*word))
            .map(str::to_string)
            .collect();
        let counted = match typed.as_slice() {
            [] => anyhow::bail!("query {query:?} has no whitespace-separated word"),
            [word] => vec![Finder::Exact(word.clone())],
            list => counted_finders(list)?,
        };
        Ok(LexicalQuery {
            raw: query.to_string(),
            typed,
            counted,
            lang,
        })
    }

    /// The query text as given.
    pub fn raw(&self) -> &str {
        &self.raw
    }

    /// The file-type restriction, if any.
    pub fn lang(&self) -> Option<&LangFilter> {
        self.lang.as_ref()
    }

    /// Whether the file at `path` with contents `text` is in the ground truth.
    pub fn matches(&self, path: &str, text: &str) -> bool {
        if let Some(lang) = &self.lang
            && !lang.matches_path(path)
        {
            return false;
        }
        self.counted.iter().all(|word| word.is_match(text))
    }

    /// The number of distinct words as typed.
    pub(super) fn typed_words(&self) -> usize {
        self.typed.len()
    }

    /// Whether `text` holds each typed word in the case as typed. The word
    /// view ranks such files as a group of their own, and lists files with
    /// only some typed words when fewer than three hold them all.
    pub(super) fn holds_typed_words(&self, text: &str) -> bool {
        self.typed.iter().all(|word| text.contains(word.as_str()))
    }

    /// The non-overlapping occurrences in `text`, summed over the counted words.
    fn occurrences(&self, text: &str) -> usize {
        self.counted.iter().map(|word| word.count(text)).sum()
    }
}

/// One finder, without case, for each counted word of a list of typed words.
fn counted_finders(typed: &[String]) -> anyhow::Result<Vec<Finder>> {
    let mut seen = BTreeSet::new();
    let distinct: Vec<&str> = typed
        .iter()
        .map(String::as_str)
        .filter(|word| seen.insert(word.to_ascii_lowercase()))
        .collect();
    let content: Vec<&str> = distinct
        .iter()
        .copied()
        .filter(|word| {
            !COMMON_WORDS
                .split_ascii_whitespace()
                .any(|common| common.eq_ignore_ascii_case(word))
        })
        .collect();
    let counted = if content.len() < 2 { distinct } else { content };
    anyhow::ensure!(
        counted.len() <= MAX_COUNTED_WORDS,
        "a list has at most {MAX_COUNTED_WORDS} counted words, not {}",
        counted.len()
    );
    counted
        .into_iter()
        .map(|word| compile_pattern(&regex::escape(word), true).map(Finder::Pattern))
        .collect()
}

/// The ground-truth file set for `query` over `files`: every matching path,
/// sorted byte-wise and de-duplicated.
pub fn ground_truth<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a str)>,
    query: &LexicalQuery,
) -> Vec<String> {
    let mut out: Vec<String> = files
        .into_iter()
        .filter(|(path, text)| query.matches(path, text))
        .map(|(path, _)| path.to_string())
        .collect();
    out.sort();
    out.dedup();
    out
}

// ============================================================================
// Line-level ground truth (literal and regex lines, the `rg` flag set)
// ============================================================================

/// How a [`LineQuery`] reads its pattern, with the two switches that change
/// what a hit is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineMode {
    /// The pattern is literal text (`-F`, and the default).
    Literal { case_insensitive: bool, word: bool },
    /// The pattern is a regex (`-E`).
    Regex { case_insensitive: bool, word: bool },
}

/// Whether a search ignores case. `-i` always does. `-S` (smart case) does
/// when no character of `pattern` is uppercase (`char::is_uppercase`). With
/// both flags, `-i` wins.
pub fn is_case_insensitive(pattern: &str, ignore_case: bool, smart_case: bool) -> bool {
    ignore_case || (smart_case && !pattern.chars().any(char::is_uppercase))
}

/// How a [`LineQuery`] finds a match.
#[derive(Debug, Clone)]
enum Finder {
    /// Case-sensitive literal text, found with `str::find`. The regex crate
    /// is not involved.
    Exact(String),
    /// Everything else, compiled by the regex crate.
    Pattern(Regex),
}

impl Finder {
    /// Whether `line` holds a match.
    fn is_match(&self, line: &str) -> bool {
        match self {
            Finder::Exact(text) => line.contains(text.as_str()),
            Finder::Pattern(re) => re.is_match(line),
        }
    }

    /// The non-overlapping matches in `text`.
    fn count(&self, text: &str) -> usize {
        match self {
            Finder::Exact(word) => text.matches(word.as_str()).count(),
            Finder::Pattern(re) => re.find_iter(text).count(),
        }
    }
}

/// A line-level ground-truth query: the lines that hold a match of a literal
/// or a regex, in the way `rg -n` reads files.
///
/// The rules (the oracle's specification of the plain-text search):
///
/// - A literal is matched as text. A regex is the regex crate's syntax.
/// - Case is exact unless the mode says otherwise. [`is_case_insensitive`]
///   turns `-i` and `-S` into that switch.
/// - The unit is a line. A line is a hit when it holds a match. An
///   empty-match regex matches every line.
/// - With `word`, the lines are those that `rg -nw` prints: the `-w` rule is
///   part of the compiled pattern (see `compile_whole_word`), so a pattern with
///   more than one possible match is searched for a match that meets the rule.
///   `git grep -nw` gives other lines on text that is not ASCII; the oracle
///   follows `rg`.
///
/// Limit: the engine and this oracle both use the regex crate. The frozen hit
/// lists in this module's tests guard against a fault in that crate.
#[derive(Debug, Clone)]
pub struct LineQuery {
    raw: String,
    mode: LineMode,
    finder: Finder,
}

impl LineQuery {
    /// Compile `pattern` under `mode`.
    ///
    /// # Errors
    ///
    /// - a literal pattern is empty (a regex may be, and then matches every
    ///   line);
    /// - a regex does not compile.
    pub fn new(pattern: &str, mode: LineMode) -> anyhow::Result<Self> {
        let finder = match mode {
            LineMode::Literal { .. } if pattern.is_empty() => {
                anyhow::bail!("a literal pattern must not be empty")
            }
            LineMode::Literal {
                case_insensitive: false,
                word: false,
            } => Finder::Exact(pattern.to_string()),
            LineMode::Literal {
                case_insensitive,
                word,
            } => Finder::Pattern(compile(&regex::escape(pattern), case_insensitive, word)?),
            LineMode::Regex {
                case_insensitive,
                word,
            } => Finder::Pattern(compile(pattern, case_insensitive, word)?),
        };
        Ok(LineQuery {
            raw: pattern.to_string(),
            mode,
            finder,
        })
    }

    /// The query for a bare identifier as `rg -nwF` reads it: a case-sensitive
    /// literal that counts only as a whole word.
    ///
    /// # Errors
    ///
    /// `word` is empty.
    pub fn whole_word(word: &str) -> anyhow::Result<Self> {
        Self::new(
            word,
            LineMode::Literal {
                case_insensitive: false,
                word: true,
            },
        )
    }

    /// The pattern as given.
    pub fn raw(&self) -> &str {
        &self.raw
    }

    /// The mode.
    pub fn mode(&self) -> LineMode {
        self.mode
    }

    /// Whether `line` (without its `\n`) is a hit.
    pub fn matches_line(&self, line: &str) -> bool {
        self.finder.is_match(line)
    }
}

/// Compile `pattern`, under the `-w` rule when `word` is set.
fn compile(pattern: &str, case_insensitive: bool, word: bool) -> anyhow::Result<Regex> {
    if word {
        compile_whole_word(pattern, case_insensitive)
    } else {
        compile_pattern(pattern, case_insensitive)
    }
}

fn compile_pattern(pattern: &str, case_insensitive: bool) -> anyhow::Result<Regex> {
    RegexBuilder::new(pattern)
        .case_insensitive(case_insensitive)
        .build()
        .map_err(|e| anyhow::anyhow!("pattern {pattern:?} does not compile: {e}"))
}

/// Compile `source` under the `-w` rule of `rg`: the pattern between a
/// start-half and an end-half word boundary, in a group of its own so that a
/// top-level alternation stays inside it:
/// `\b{start-half}(?:SOURCE)\b{end-half}`.
///
/// ripgrep 14 and later build the rule this way (15.2.0 checked). This is the
/// oracle's own copy of that construction. Each assertion reads the one
/// character next to the match, so:
///
/// - the engine looks for a match that meets the rule: `foo|foobar` matches in
///   `foobar`;
/// - a pattern that starts or ends with a non-word character is read at the
///   character next to the match.
///
/// A word character is a character of the regex crate's Unicode `\w`: letters,
/// marks, decimal digits, connector punctuation and join controls.
/// `git grep -w` takes each byte from 0x80 up as a non-word character, so it
/// matches `cafe` in `cafeé`; `rg -w` does not, and the oracle follows `rg`.
///
/// `source` compiles alone first. Wrapped, a pattern such as `a)(b` would read
/// as the valid group `(?:a)(b)`. A `(?x)` pattern that ends with a comment
/// would take the closing parenthesis into the comment; the second form ends
/// the comment with a line break, which `(?x)` mode ignores.
fn compile_whole_word(source: &str, case_insensitive: bool) -> anyhow::Result<Regex> {
    compile_pattern(source, case_insensitive)?;
    let wrapped = |line_break: &str| {
        compile_pattern(
            &format!(r"\b{{start-half}}(?:{source}{line_break})\b{{end-half}}"),
            case_insensitive,
        )
    };
    wrapped("").or_else(|first| wrapped("\n").map_err(|_| first))
}

/// The lines of `text` as `rg` reads them, with 1-based numbers. Lines split
/// on `\n` only, so a `\r` stays in the line. A final `\n` ends the last line
/// and does not start another. An empty text has no line.
fn numbered_lines(text: &str) -> impl Iterator<Item = (u32, &str)> {
    let body = text.strip_suffix('\n').unwrap_or(text);
    (!text.is_empty())
        .then(|| body.split('\n'))
        .into_iter()
        .flatten()
        .enumerate()
        .map_while(|(idx, line)| Some((u32::try_from(idx + 1).ok()?, line)))
}

/// Every `(path, 1-based line)` over `files` that is a hit of `query`.
pub fn line_truth<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a str)>,
    query: &LineQuery,
) -> BTreeSet<(String, u32)> {
    let mut out = BTreeSet::new();
    for (path, text) in files {
        for (number, line) in numbered_lines(text) {
            if query.matches_line(line) {
                out.insert((path.to_string(), number));
            }
        }
    }
    out
}

// ============================================================================
// Baselines
// ============================================================================

/// The file order `rg --sort path` produces: ripgrep sorts each directory's
/// entries by file name and walks depth-first, which is a component-wise
/// comparison (`std::path::Path`'s `Ord`). It differs from a raw byte-wise
/// sort of the full path only when a sibling name extends a directory name
/// with a byte below `/` — `a/b.rs` sorts before `a.rs` here, after it
/// byte-wise.
pub fn rg_path_cmp(a: &str, b: &str) -> Ordering {
    Path::new(a).cmp(Path::new(b))
}

/// `alphabetical` baseline: the ground-truth set in `rg -l --sort path`
/// order.
pub fn baseline_alphabetical(ground_truth: &[String]) -> Vec<String> {
    let mut v = ground_truth.to_vec();
    v.sort_by(|a, b| rg_path_cmp(a, b));
    v
}

/// `occurrence-count` baseline: the ground-truth set sorted by the total
/// number of (non-overlapping) occurrences of every counted word of `query`,
/// under its case rule, descending; ties in [`rg_path_cmp`] order. A path whose
/// text `text_of` cannot supply counts 0.
pub fn baseline_occurrence_count<'a>(
    ground_truth: &[String],
    query: &LexicalQuery,
    text_of: impl Fn(&str) -> Option<&'a str>,
) -> Vec<String> {
    let mut scored: Vec<(usize, &String)> = ground_truth
        .iter()
        .map(|path| {
            let count = text_of(path).map_or(0, |text| query.occurrences(text));
            (count, path)
        })
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| rg_path_cmp(a.1, b.1)));
    scored.into_iter().map(|(_, p)| p.clone()).collect()
}

/// One output line of the simulated `rg`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RgLine {
    /// Repo-relative path.
    pub path: String,
    /// 1-based line number.
    pub line: u32,
    /// Byte offset just past this line's `\n` in the simulated output — the
    /// number of output bytes up to and including this line.
    pub end: usize,
}

/// Simulated `rg -n --sort path` output (see [`simulate_rg_fixed`] and
/// [`simulate_rg_word`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RgSimulation {
    output: Vec<u8>,
    lines: Vec<RgLine>,
}

impl RgSimulation {
    /// The simulated stdout bytes.
    pub fn output(&self) -> &[u8] {
        &self.output
    }

    /// Total simulated stdout bytes.
    pub fn total_bytes(&self) -> usize {
        self.output.len()
    }

    /// Every emitted line, in output order.
    pub fn lines(&self) -> &[RgLine] {
        &self.lines
    }

    /// Output bytes up to and including line `line` of `path`, or `None` if
    /// that line is not in the output (it does not contain the pattern).
    pub fn bytes_through(&self, path: &str, line: u32) -> Option<usize> {
        self.lines
            .iter()
            .find(|l| l.line == line && l.path == path)
            .map(|l| l.end)
    }
}

/// Simulate `rg -n -F --sort path <pattern>` (what an agent types) over
/// `files`, with no `rg` binary: one `path:line:content\n` record per line
/// containing `pattern` as a case-sensitive literal, files in
/// [`rg_path_cmp`] order.
///
/// Lines split on `\n` only, so a `\r` before it stays in the content, and a
/// final line without a trailing newline still gets one — both as `rg`
/// prints them. Not modeled: `rg`'s binary-file suppression and UTF-8 BOM
/// stripping (the oracle's universe is UTF-8 text; both are corner cases).
pub fn simulate_rg_fixed<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a str)>,
    pattern: &str,
) -> RgSimulation {
    render_rg(files, |line| line.contains(pattern))
}

/// Simulate `rg -n -w --sort path <word>` over `files` for a bare
/// identifier: one `path:line:content\n` record per line that holds `word`
/// as a whole word ([`LineQuery`] with `word` set, case-sensitive), files in
/// [`rg_path_cmp`] order. What is not modeled is the same as for
/// [`simulate_rg_fixed`].
///
/// # Errors
///
/// Returns an error if `word` is empty.
pub fn simulate_rg_word<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a str)>,
    word: &str,
) -> anyhow::Result<RgSimulation> {
    let query = LineQuery::whole_word(word)?;
    Ok(render_rg(files, |line| query.matches_line(line)))
}

/// The `rg -n --sort path` output for the lines of `files` that `is_hit`
/// accepts.
fn render_rg<'a>(
    files: impl IntoIterator<Item = (&'a str, &'a str)>,
    is_hit: impl Fn(&str) -> bool,
) -> RgSimulation {
    let mut ordered: Vec<(&str, &str)> = files.into_iter().collect();
    ordered.sort_by(|a, b| rg_path_cmp(a.0, b.0));

    let mut sim = RgSimulation::default();
    for (path, text) in ordered {
        for (line_no, line) in numbered_lines(text) {
            if !is_hit(line) {
                continue;
            }
            sim.output.extend_from_slice(path.as_bytes());
            sim.output.push(b':');
            sim.output.extend_from_slice(line_no.to_string().as_bytes());
            sim.output.push(b':');
            sim.output.extend_from_slice(line.as_bytes());
            sim.output.push(b'\n');
            sim.lines.push(RgLine {
                path: path.to_string(),
                line: line_no,
                end: sim.output.len(),
            });
        }
    }
    sim
}
// ============================================================================
// File filters (`-t TYPE` and `-g GLOB`): the oracle's own copy of the rg rules
// ============================================================================

/// One `rg` default file type: the names `-t` accepts, the `lang` values a
/// golden entry may use for it, the token the scoreboard passes as `-t`, and
/// the file-name globs that define it.
///
/// The globs are a copy of the `ignore` crate's default type table
/// (`ignore` 0.4.25, `src/default_types.rs`): `js` line 118, `json` line 119,
/// `markdown`/`md` line 173, `py`/`python` line 217, `rust` line 241, `toml`
/// line 299, `ts`/`typescript` line 300. This module does not import
/// `ignore`: the copy is the point, so a change in that table moves the
/// scoreboard instead of flowing through. Types match the file name only, and
/// case-sensitively.
#[derive(Debug, PartialEq, Eq)]
struct TypeSpec {
    /// The token passed as `-t`.
    token: &'static str,
    /// Every name `-t` accepts for the type.
    names: &'static [&'static str],
    /// The `lang` values a golden entry may use.
    langs: &'static [&'static str],
    /// File-name globs: `*SUFFIX` (the name ends with `SUFFIX`) or a whole
    /// file name.
    globs: &'static [&'static str],
}

const TYPES: &[TypeSpec] = &[
    TypeSpec {
        token: "ts",
        names: &["ts", "typescript"],
        langs: &["typescript", "tsx", "ts"],
        globs: &["*.ts", "*.tsx", "*.cts", "*.mts"],
    },
    TypeSpec {
        token: "js",
        names: &["js"],
        langs: &["javascript", "js"],
        globs: &["*.js", "*.jsx", "*.vue", "*.cjs", "*.mjs"],
    },
    TypeSpec {
        token: "py",
        names: &["py", "python"],
        langs: &["python", "py"],
        globs: &["*.py", "*.pyi"],
    },
    TypeSpec {
        token: "rust",
        names: &["rust"],
        langs: &["rust"],
        globs: &["*.rs"],
    },
    TypeSpec {
        token: "json",
        names: &["json"],
        langs: &["json"],
        globs: &["*.json", "composer.lock", "*.sarif"],
    },
    TypeSpec {
        token: "md",
        names: &["markdown", "md"],
        langs: &["markdown", "md"],
        globs: &[
            "*.markdown",
            "*.md",
            "*.mdown",
            "*.mdwn",
            "*.mkd",
            "*.mkdn",
            "*.mdx",
        ],
    },
    TypeSpec {
        token: "toml",
        names: &["toml"],
        langs: &["toml"],
        globs: &["*.toml", "Cargo.lock"],
    },
];

/// Whether the type glob `glob` fits the file name `name`.
fn type_glob_fits(glob: &str, name: &str) -> bool {
    match glob.strip_prefix('*') {
        Some(suffix) => name.ends_with(suffix),
        None => name == glob,
    }
}

/// A file-type restriction: one `rg` default type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LangFilter {
    spec: &'static TypeSpec,
}

impl LangFilter {
    /// Resolve a golden `lang` value, case-insensitively.
    ///
    /// # Errors
    ///
    /// The value names no supported type.
    pub fn parse(value: &str) -> anyhow::Result<Self> {
        let lower = value.to_ascii_lowercase();
        TYPES
            .iter()
            .find(|t| t.langs.contains(&lower.as_str()))
            .map(|spec| LangFilter { spec })
            .ok_or_else(|| anyhow::anyhow!("unsupported lang value {value:?}"))
    }

    /// Resolve a `-t` value exactly as `rg` reads it: a type name, case
    /// sensitive.
    ///
    /// # Errors
    ///
    /// The oracle has no copy of that type.
    pub fn from_type_name(name: &str) -> anyhow::Result<Self> {
        TYPES
            .iter()
            .find(|t| t.names.contains(&name))
            .map(|spec| LangFilter { spec })
            .ok_or_else(|| anyhow::anyhow!("the oracle has no copy of file type {name:?}"))
    }

    /// The token to pass as `-t`.
    pub fn type_token(&self) -> &'static str {
        self.spec.token
    }

    /// The type's file-name globs.
    pub fn globs(&self) -> &'static [&'static str] {
        self.spec.globs
    }

    /// Whether the file name of `path` (the part after the last `/`) is in
    /// the type.
    pub fn matches_path(&self, path: &str) -> bool {
        let name = path.rsplit('/').next().unwrap_or(path);
        self.spec.globs.iter().any(|g| type_glob_fits(g, name))
    }
}

/// One `-g` glob, compiled to a regex over a `/`-separated relative path.
#[derive(Debug, Clone)]
struct GlobRule {
    regex: Regex,
    /// A trailing `/`: the glob names folders only.
    dir_only: bool,
    /// A leading `!`: a match leaves the path out.
    negated: bool,
}

/// Compile a `-g` glob. The oracle covers the gitignore subset the golden
/// entries use: literals, `*`, `?`, `**`, a leading `!` and a trailing `/`.
/// A glob with a `/` (after dropping a trailing one) is anchored to the root;
/// any other glob fits at any depth.
///
/// # Errors
///
/// An empty glob, or one with a character class, an alternation or an escape.
fn compile_glob(glob: &str) -> anyhow::Result<GlobRule> {
    let (negated, body) = match glob.strip_prefix('!') {
        Some(rest) => (true, rest),
        None => (false, glob),
    };
    let (body, dir_only) = match body.strip_suffix('/') {
        Some(rest) => (rest, true),
        None => (body, false),
    };
    if body.is_empty() {
        anyhow::bail!("glob {glob:?} is empty");
    }
    if body.contains(['[', ']', '{', '}', '\\']) {
        anyhow::bail!("glob {glob:?}: the oracle covers `*`, `?`, `**`, `!` and a trailing `/`");
    }
    let anchored = body.contains('/');
    let chars: Vec<char> = body.strip_prefix('/').unwrap_or(body).chars().collect();
    let mut pattern = String::from("^");
    if !anchored {
        pattern.push_str("(?:.*/)?");
    }
    let mut i = 0;
    // Each step moves `i` forward.
    while let Some(&c) = chars.get(i) {
        if c == '*' && chars.get(i + 1) == Some(&'*') {
            let at_start = i == 0 || chars.get(i - 1) == Some(&'/');
            if at_start && chars.get(i + 2) == Some(&'/') {
                pattern.push_str("(?:.*/)?");
                i += 3;
            } else {
                pattern.push_str(".*");
                i += 2;
            }
        } else if c == '*' {
            pattern.push_str("[^/]*");
            i += 1;
        } else if c == '?' {
            pattern.push_str("[^/]");
            i += 1;
        } else {
            pattern.push_str(&regex::escape(&c.to_string()));
            i += 1;
        }
    }
    pattern.push('$');
    let regex =
        Regex::new(&pattern).map_err(|e| anyhow::anyhow!("glob {glob:?} does not compile: {e}"))?;
    Ok(GlobRule {
        regex,
        dir_only,
        negated,
    })
}

/// The `-t` and `-g` filters of one query, with `rg`'s rules:
///
/// - A path passes when it is in at least one selected type (no type selected
///   means every path).
/// - Globs follow the `ignore` crate's override rules. The last glob that
///   fits a path decides: a `!` glob leaves the path out, any other glob
///   keeps it. A file no glob fits is left out when some glob keeps paths.
/// - A glob that leaves out a folder leaves out every file below it.
#[derive(Debug, Clone, Default)]
pub struct PathFilter {
    types: Vec<LangFilter>,
    rules: Vec<GlobRule>,
}

impl PathFilter {
    /// A filter that keeps every path.
    pub fn new() -> Self {
        PathFilter::default()
    }

    /// Select the type `name` (a `-t` value).
    ///
    /// # Errors
    ///
    /// The oracle has no copy of that type.
    pub fn with_type(mut self, name: &str) -> anyhow::Result<Self> {
        self.types.push(LangFilter::from_type_name(name)?);
        Ok(self)
    }

    /// Add the glob `glob` (a `-g` value).
    ///
    /// # Errors
    ///
    /// See `compile_glob`: an empty glob or a syntax the oracle does not cover.
    pub fn with_glob(mut self, glob: &str) -> anyhow::Result<Self> {
        self.rules.push(compile_glob(glob)?);
        Ok(self)
    }

    /// Whether the filter keeps every path.
    pub fn is_empty(&self) -> bool {
        self.types.is_empty() && self.rules.is_empty()
    }

    /// Whether the glob rules leave `path` out. `is_dir` marks a folder.
    fn glob_leaves_out(&self, path: &str, is_dir: bool) -> bool {
        let fit = self
            .rules
            .iter()
            .rev()
            .find(|r| (!r.dir_only || is_dir) && r.regex.is_match(path));
        match fit {
            Some(rule) => rule.negated,
            None => !is_dir && self.rules.iter().any(|r| !r.negated),
        }
    }

    /// Whether the file at `path` (relative, `/`-separated) passes.
    pub fn keeps(&self, path: &str) -> bool {
        if !self.rules.is_empty() {
            for (idx, _) in path.match_indices('/') {
                if let Some(folder) = path.get(..idx)
                    && self.glob_leaves_out(folder, true)
                {
                    return false;
                }
            }
            if self.glob_leaves_out(path, false) {
                return false;
            }
        }
        self.types.is_empty() || self.types.iter().any(|t| t.matches_path(path))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // test code — unwrap/expect acceptable for test assertions
mod tests {
    use super::*;

    fn q(query: &str) -> LexicalQuery {
        LexicalQuery::new(query, None).unwrap()
    }

    fn hit(query: &str, text: &str) -> bool {
        q(query).matches("f.rs", text)
    }

    fn strings(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    // --- query construction -------------------------------------------------

    #[test]
    fn empty_or_blank_query_is_rejected() {
        assert!(LexicalQuery::new("", None).is_err());
        assert!(LexicalQuery::new(" \t ", None).is_err());
    }

    #[test]
    fn raw_query_round_trips() {
        assert_eq!(q("build lock").raw(), "build lock");
    }

    // --- the word rule of a list ----------------------------------------------

    #[test]
    fn a_list_of_words_ignores_case() {
        assert!(hit("Build lock", "BUILD a LOCK"));
    }

    #[test]
    fn one_word_keeps_its_case_also_when_typed_twice() {
        for query in ["Lock", "  Lock  ", "Lock Lock"] {
            assert!(hit(query, "a Lock"), "{query:?}");
            assert!(!hit(query, "a lock"), "{query:?}");
        }
    }

    #[test]
    fn common_words_do_not_count_without_case() {
        assert!(hit("Where is the lock file", "a LOCK File"));
        assert!(!hit("where is the lock file", "where is the lock"));
    }

    #[test]
    fn fewer_than_two_counted_words_make_every_word_count() {
        assert!(hit("the lock", "THE LOCK"));
        assert!(!hit("the lock", "lock"));
        assert!(!hit("the The lock", "lock"), "`the The` is one word");
        assert!(hit("of the", "Of The"));
        assert!(!hit("of the", "of"));
    }

    #[test]
    fn words_that_differ_in_case_count_one_time() {
        // One counted word, but two typed words: the list ignores case.
        assert!(hit("Timeout timeout", "TIMEOUT"));
    }

    #[test]
    fn matching_follows_unicode_case_and_typed_words_follow_ascii_case() {
        assert!(hit("über lock", "ÜBER LOCK"));
        // `Über` and `über` differ in more than ASCII case: two counted words.
        // With `the` they are two content words, so `the` does not count.
        assert!(hit("Über über the", "über"));
        // A no-break space does not split: the pattern is one exact word.
        assert!(!hit("Big\u{a0}Lock", "big\u{a0}lock"));
    }

    #[test]
    fn the_word_rule_has_sixty_common_words() {
        let words: BTreeSet<&str> = COMMON_WORDS.split_ascii_whitespace().collect();
        assert_eq!(COMMON_WORDS.split_ascii_whitespace().count(), 60);
        assert_eq!(words.len(), 60, "no word is there twice");
        for word in words {
            assert!(hit(&format!("{word} alpha beta"), "alpha beta"), "{word}");
        }
    }

    #[test]
    fn a_list_has_at_most_sixteen_counted_words() {
        let sixteen: Vec<String> = (0..16).map(|i| format!("w{i:02}")).collect();
        let sixteen = sixteen.join(" ");
        assert!(LexicalQuery::new(&format!("the {sixteen} W00"), None).is_ok());
        let error = LexicalQuery::new(&format!("{sixteen} w16"), None).unwrap_err();
        assert!(error.to_string().contains("16 counted words"), "{error}");
    }

    // --- and ------------------------------------------------------------------

    #[test]
    fn and_needs_every_whitespace_token_somewhere_in_the_file() {
        assert!(hit("foo bar", "bar on line one\nfoo on line two"));
        assert!(!hit("foo bar", "only foo here"));
    }

    #[test]
    fn and_is_a_case_sensitive_substring_match() {
        assert!(hit("staleness", "fn check_staleness() {}"));
        assert!(!hit("Staleness", "fn check_staleness() {}"));
        assert!(hit("STALENESS", "const STALENESS_LIMIT: u8 = 1;"));
    }

    #[test]
    fn and_treats_punctuation_as_part_of_the_token() {
        assert!(hit("-D warnings", "cargo clippy -- -D warnings"));
        assert!(!hit("-D warnings", "D warnings"));
        assert!(hit("Option<&str>", "fn f(x: Option<&str>) {}"));
        assert!(hit("::new(", "let v = Vec::new();"));
    }

    #[test]
    fn and_splits_the_query_on_any_whitespace() {
        assert!(hit("  foo\t\tbar ", "foo bar"));
    }

    // --- file types (-t) ------------------------------------------------------

    #[test]
    fn a_type_matches_the_file_name_globs_of_the_rg_table() {
        let ts = LangFilter::from_type_name("ts").unwrap();
        for p in ["a.ts", "src/b.tsx", "c.mts", "d/e.cts"] {
            assert!(ts.matches_path(p), "{p}");
        }
        assert!(!ts.matches_path("e.js"));
        let js = LangFilter::from_type_name("js").unwrap();
        for p in ["a.js", "b.jsx", "c.vue", "d.cjs", "e.mjs"] {
            assert!(js.matches_path(p), "{p}");
        }
        assert!(!js.matches_path("a.ts"));
        let py = LangFilter::from_type_name("py").unwrap();
        assert!(py.matches_path("a.py") && py.matches_path("a.pyi"));
        let md = LangFilter::from_type_name("md").unwrap();
        for p in ["README.md", "x.markdown", "x.mdx", "x.mkd"] {
            assert!(md.matches_path(p), "{p}");
        }
        assert!(
            LangFilter::from_type_name("rust")
                .unwrap()
                .matches_path("a/b.rs")
        );
    }

    #[test]
    fn the_file_name_globs_of_a_type_fit_whole_names() {
        let toml = LangFilter::from_type_name("toml").unwrap();
        assert!(toml.matches_path("Cargo.lock") && toml.matches_path("x/Cargo.lock"));
        assert!(!toml.matches_path("cargo.lock") && !toml.matches_path("Cargo.lock.bak"));
        let json = LangFilter::from_type_name("json").unwrap();
        assert!(json.matches_path("composer.lock") && json.matches_path("a.sarif"));
        assert!(!json.matches_path("mycomposer.lock"));
    }

    #[test]
    fn a_type_match_is_case_sensitive_and_reads_the_file_name_only() {
        let md = LangFilter::from_type_name("md").unwrap();
        assert!(!md.matches_path("README.MD"));
        assert!(!md.matches_path("docs.md/notes"));
    }

    #[test]
    fn a_type_has_every_rg_name() {
        assert_eq!(
            LangFilter::from_type_name("typescript").unwrap(),
            LangFilter::from_type_name("ts").unwrap()
        );
        assert_eq!(
            LangFilter::from_type_name("python").unwrap(),
            LangFilter::from_type_name("py").unwrap()
        );
        assert_eq!(
            LangFilter::from_type_name("markdown").unwrap(),
            LangFilter::from_type_name("md").unwrap()
        );
        assert!(LangFilter::from_type_name("TS").is_err());
        assert!(LangFilter::from_type_name("haskell").is_err());
    }

    #[test]
    fn a_golden_lang_value_maps_to_its_rg_type_token() {
        let token = |lang: &str| LangFilter::parse(lang).unwrap().type_token();
        assert_eq!(token("javascript"), "js");
        assert_eq!(token("typescript"), "ts");
        assert_eq!(token("tsx"), "ts");
        assert_eq!(token("python"), "py");
        assert_eq!(token("rust"), "rust");
        assert_eq!(token("json"), "json");
        assert_eq!(token("markdown"), "md");
        assert_eq!(token("toml"), "toml");
        assert_eq!(token("TOML"), "toml");
        assert!(LangFilter::parse("haskell").is_err());
        assert!(LangFilter::parse("").is_err());
    }

    // --- path filter (-t and -g) ----------------------------------------------

    fn globbed(globs: &[&str]) -> PathFilter {
        globs
            .iter()
            .try_fold(PathFilter::new(), |f, g| f.with_glob(g))
            .unwrap()
    }

    #[test]
    fn an_empty_filter_keeps_every_path() {
        let f = PathFilter::new();
        assert!(f.is_empty());
        assert!(f.keeps("a/b.rs") && f.keeps("Makefile"));
    }

    #[test]
    fn a_glob_without_a_slash_fits_at_any_depth() {
        let f = globbed(&["*.rs"]);
        assert!(f.keeps("a.rs") && f.keeps("src/deep/b.rs"));
        assert!(!f.keeps("a.py"));
    }

    #[test]
    fn a_glob_with_a_slash_is_anchored_to_the_root() {
        let f = globbed(&["src/*.rs"]);
        assert!(f.keeps("src/a.rs"));
        assert!(!f.keeps("src/deep/a.rs") && !f.keeps("other/src/a.rs"));
        let g = globbed(&["/main.rs"]);
        assert!(g.keeps("main.rs") && !g.keeps("src/main.rs"));
    }

    #[test]
    fn a_double_star_crosses_folders() {
        let f = globbed(&["src/**/*.rs"]);
        assert!(f.keeps("src/a.rs") && f.keeps("src/x/y/b.rs"));
        assert!(!f.keeps("lib/a.rs"));
        let g = globbed(&["**/test_*.py"]);
        assert!(g.keeps("test_a.py") && g.keeps("x/y/test_a.py"));
    }

    #[test]
    fn a_star_does_not_cross_a_slash_and_a_question_mark_is_one_character() {
        assert!(!globbed(&["a/*.rs"]).keeps("a/b/c.rs"));
        let f = globbed(&["?.rs"]);
        assert!(f.keeps("a.rs") && !f.keeps("ab.rs"));
    }

    #[test]
    fn a_negated_glob_leaves_out_what_it_fits() {
        let f = globbed(&["!*.md"]);
        assert!(f.keeps("a.rs") && f.keeps("src/b.py"));
        assert!(!f.keeps("README.md") && !f.keeps("docs/x.md"));
    }

    #[test]
    fn a_negated_glob_that_fits_a_folder_leaves_out_everything_below_it() {
        let f = globbed(&["!tests"]);
        assert!(!f.keeps("tests/a.rs") && !f.keeps("tests/deep/b.rs"));
        assert!(f.keeps("src/a.rs"));
        // The glob floats: a folder of that name at any depth is left out.
        assert!(!f.keeps("src/tests/a.rs"));
        assert!(!f.keeps("src/tests"));
    }

    #[test]
    fn a_glob_with_a_trailing_slash_names_folders_only() {
        let f = globbed(&["!build/"]);
        assert!(!f.keeps("build/a.rs") && !f.keeps("x/build/a.rs"));
        assert!(f.keeps("build"));
    }

    #[test]
    fn the_last_glob_that_fits_decides() {
        let f = globbed(&["!*.md", "README.md"]);
        assert!(f.keeps("README.md"));
        assert!(!f.keeps("CHANGELOG.md"));
        let g = globbed(&["README.md", "!*.md"]);
        assert!(!g.keeps("README.md"));
    }

    #[test]
    fn a_whitelist_glob_leaves_out_a_file_no_glob_fits() {
        let f = globbed(&["*.rs", "*.py"]);
        assert!(f.keeps("a.rs") && f.keeps("b.py"));
        assert!(!f.keeps("c.md") && !f.keeps("Makefile"));
    }

    #[test]
    fn a_glob_the_oracle_does_not_cover_is_refused() {
        for glob in ["", "!", "/", "*.[ch]", "*.{rs,py}", "a\\*"] {
            assert!(PathFilter::new().with_glob(glob).is_err(), "{glob:?}");
        }
    }

    #[test]
    fn a_type_and_a_glob_must_both_pass() {
        let f = PathFilter::new()
            .with_type("rust")
            .unwrap()
            .with_glob("!tests")
            .unwrap();
        assert!(f.keeps("src/a.rs"));
        assert!(!f.keeps("tests/a.rs") && !f.keeps("src/a.py"));
    }

    #[test]
    fn several_types_are_a_union() {
        let f = PathFilter::new()
            .with_type("rust")
            .unwrap()
            .with_type("py")
            .unwrap();
        assert!(f.keeps("a.rs") && f.keeps("b.py") && !f.keeps("c.md"));
        assert!(PathFilter::new().with_type("nope").is_err());
    }

    // --- ground truth -----------------------------------------------------------

    #[test]
    fn ground_truth_is_the_sorted_set_of_matching_files() {
        let files = [
            ("z.rs", "fn foo() {}"),
            ("b.rs", "fn bar() {}"),
            ("a.rs", "fn foo_bar() {}"),
        ];
        let gt = ground_truth(files, &q("foo"));
        assert_eq!(gt, strings(&["a.rs", "z.rs"]));
    }

    #[test]
    fn ground_truth_applies_the_type_filter() {
        let files = [
            ("Cargo.toml", "rskim-core = 1"),
            ("README.md", "rskim-core"),
        ];
        let query =
            LexicalQuery::new("rskim-core", Some(LangFilter::parse("toml").unwrap())).unwrap();
        assert_eq!(ground_truth(files, &query), strings(&["Cargo.toml"]));
    }

    // --- path order -------------------------------------------------------------

    #[test]
    fn rg_path_order_is_component_wise_not_byte_wise() {
        // Byte-wise, "a.rs" < "a/b.rs" ('.' < '/'); `rg --sort path` walks the
        // directory "a" before its sibling file "a.rs".
        let mut paths = strings(&["a.rs", "a/b.rs", "B.rs", "a-b.rs"]);
        paths.sort_by(|x, y| rg_path_cmp(x, y));
        assert_eq!(paths, strings(&["B.rs", "a/b.rs", "a-b.rs", "a.rs"]));
    }

    // --- baselines --------------------------------------------------------------

    #[test]
    fn baseline_alphabetical_uses_rg_path_order() {
        let gt = strings(&["b.rs", "a.rs", "a/x.rs"]);
        assert_eq!(
            baseline_alphabetical(&gt),
            strings(&["a/x.rs", "a.rs", "b.rs"])
        );
    }

    #[test]
    fn baseline_occurrence_count_sorts_by_total_token_occurrences_descending() {
        let texts = [
            ("a.rs", "build x build x lock"),
            ("b.rs", "build lock"),
            ("c.rs", "lock lock lock lock build"),
        ];
        let gt = strings(&["a.rs", "b.rs", "c.rs"]);
        let text_of = |p: &str| texts.iter().find(|(k, _)| *k == p).map(|(_, v)| *v);
        assert_eq!(
            baseline_occurrence_count(&gt, &q("build lock"), text_of),
            strings(&["c.rs", "a.rs", "b.rs"])
        );
    }

    #[test]
    fn baseline_occurrence_count_counts_non_overlapping_and_breaks_ties_by_path() {
        let texts = [("b.rs", "aaaa"), ("a.rs", "aa aa")];
        let gt = strings(&["b.rs", "a.rs"]);
        let text_of = |p: &str| texts.iter().find(|(k, _)| *k == p).map(|(_, v)| *v);
        // "aaaa" holds 2 non-overlapping "aa", same as "aa aa" → tie → path order.
        assert_eq!(
            baseline_occurrence_count(&gt, &q("aa"), text_of),
            strings(&["a.rs", "b.rs"])
        );
    }

    #[test]
    fn baseline_occurrence_count_of_a_list_counts_the_counted_words_without_case() {
        let texts = [
            ("a.rs", "build lock the the the the"),
            ("b.rs", "Build LOCK Lock"),
        ];
        let gt = strings(&["a.rs", "b.rs"]);
        let text_of = |p: &str| texts.iter().find(|(k, _)| *k == p).map(|(_, v)| *v);
        assert_eq!(
            baseline_occurrence_count(&gt, &q("the build lock"), text_of),
            strings(&["b.rs", "a.rs"])
        );
    }

    #[test]
    fn simulated_rg_emits_path_line_content_in_rg_path_order() {
        let files = [
            ("b.rs", "no match\nfoo here\n"),
            ("a.rs", "foo first\nfoo foo twice\n"),
            ("c.rs", "nothing\n"),
        ];
        let sim = simulate_rg_fixed(files, "foo");
        assert_eq!(
            String::from_utf8(sim.output().to_vec()).unwrap(),
            "a.rs:1:foo first\na.rs:2:foo foo twice\nb.rs:2:foo here\n"
        );
        assert_eq!(sim.total_bytes(), sim.output().len());
        assert_eq!(sim.lines().len(), 3);
    }

    #[test]
    fn simulated_rg_keeps_carriage_returns_and_terminates_the_last_line() {
        let sim = simulate_rg_fixed([("w.rs", "foo\r\nbar foo")], "foo");
        assert_eq!(sim.output(), b"w.rs:1:foo\r\nw.rs:2:bar foo\n");
    }

    #[test]
    fn simulated_rg_bytes_through_counts_up_to_and_including_the_line() {
        let files = [("a.rs", "foo\n"), ("b.rs", "x\nfoo def\n")];
        let sim = simulate_rg_fixed(files, "foo");
        let first = "a.rs:1:foo\n".len();
        assert_eq!(sim.bytes_through("a.rs", 1), Some(first));
        assert_eq!(
            sim.bytes_through("b.rs", 2),
            Some(first + "b.rs:2:foo def\n".len())
        );
        assert_eq!(sim.bytes_through("b.rs", 1), None, "non-matching line");
        assert_eq!(sim.bytes_through("zz.rs", 1), None, "unknown file");
    }

    #[test]
    fn simulated_rg_with_no_match_is_empty() {
        let sim = simulate_rg_fixed([("a.rs", "bar\n")], "foo");
        assert_eq!(sim.total_bytes(), 0);
        assert!(sim.lines().is_empty());
    }

    // --- whole-word lines -----------------------------------------------------

    fn ww(word: &str) -> LineQuery {
        LineQuery::whole_word(word).unwrap()
    }

    #[test]
    fn a_word_between_non_word_characters_is_a_whole_word() {
        let q = ww("foo");
        for line in [
            "foo",
            "foo()",
            "a.foo(b)",
            "let x = foo;",
            "-foo-",
            "::foo::bar",
            "\tfoo\r",
        ] {
            assert!(q.matches_line(line), "{line:?}");
        }
    }

    #[test]
    fn a_word_next_to_a_letter_digit_or_underscore_is_not_a_whole_word() {
        let q = ww("foo");
        for line in [
            "foobar",
            "barfoo",
            "foo_bar",
            "_foo",
            "foo2",
            "2foo",
            "\u{e9}foo",
            "foo\u{e9}",
            "\u{663}foo",
        ] {
            assert!(!q.matches_line(line), "{line:?}");
        }
    }

    #[test]
    fn a_later_whole_word_counts_when_an_earlier_occurrence_is_inside_a_longer_word() {
        let q = ww("foo");
        assert!(q.matches_line("foobar foo"));
        assert!(q.matches_line("xfoo foo!"));
        assert!(!q.matches_line("foobar xfoo"));
    }

    #[test]
    fn overlapping_occurrences_are_all_tried() {
        // "aa" starts at 0 (a letter follows) and at 1 (a letter precedes):
        // neither is a whole word.
        assert!(!ww("aa").matches_line("aaa-"));
        // "a-a" starts at 1 (a letter precedes) and, overlapping it, at 3
        // ('-' precedes, the line ends): only the second is a whole word.
        assert!(ww("a-a").matches_line("xa-a-a"));
    }

    #[test]
    fn matching_is_case_sensitive_and_literal() {
        assert!(!ww("foo").matches_line("Foo"));
        assert!(!ww("f.o").matches_line("foo"), "the word is not a regex");
        assert!(ww("a.b").matches_line("a.b"));
    }

    #[test]
    fn an_empty_word_is_refused() {
        assert!(LineQuery::whole_word("").is_err());
    }

    #[test]
    fn whole_word_lines_give_path_and_one_based_line_over_every_file() {
        let files = [
            ("a.rs", "fn foo() {}\nlet foobar = 1;\n// foo again\n"),
            ("b.txt", "nothing\nfoo\n"),
            ("c.rs", "foo_bar\n"),
        ];
        let got = line_truth(files, &ww("foo"));
        let want: BTreeSet<(String, u32)> = [("a.rs", 1), ("a.rs", 3), ("b.txt", 2)]
            .into_iter()
            .map(|(p, l)| (p.to_string(), l))
            .collect();
        assert_eq!(got, want);
    }

    #[test]
    fn a_crlf_line_keeps_its_line_number() {
        let got = line_truth([("w.rs", "x\r\nfoo\r\ny")], &ww("foo"));
        assert_eq!(
            got.into_iter().collect::<Vec<_>>(),
            [("w.rs".to_string(), 2)]
        );
    }

    // --- line-level ground truth (literal and regex) ---------------------------

    // One frozen fixture. Every table below was derived by hand from these
    // lines (`\r` and `é` are real bytes of the text), not by running the
    // oracle:
    //
    //   src/a.rs     1 `fn run() {}`
    //                2 `let running = run();`
    //                3 `// Run it`
    //                4 `RUN run_all`
    //                5 `` (the text ends in `\n\n`)
    //   docs/b.txt   1 `x_run y\r`
    //                2 `run-time`
    //                3 `érun`
    //                4 `érun run`
    //   blank.txt    1 `` (the text is `\n`)
    //   empty.txt    no line (the text is empty)
    const LINE_FIXTURE: [(&str, &str); 4] = [
        (
            "src/a.rs",
            "fn run() {}\nlet running = run();\n// Run it\nRUN run_all\n\n",
        ),
        (
            "docs/b.txt",
            "x_run y\r\nrun-time\n\u{e9}run\n\u{e9}run run\n",
        ),
        ("blank.txt", "\n"),
        ("empty.txt", ""),
    ];

    fn literal(case_insensitive: bool, word: bool) -> LineMode {
        LineMode::Literal {
            case_insensitive,
            word,
        }
    }

    fn regex_mode(case_insensitive: bool, word: bool) -> LineMode {
        LineMode::Regex {
            case_insensitive,
            word,
        }
    }

    fn lq(pattern: &str, mode: LineMode) -> LineQuery {
        LineQuery::new(pattern, mode).unwrap()
    }

    fn truth(pattern: &str, mode: LineMode) -> BTreeSet<(String, u32)> {
        line_truth(LINE_FIXTURE, &lq(pattern, mode))
    }

    fn hits(table: &[(&str, &[u32])]) -> BTreeSet<(String, u32)> {
        table
            .iter()
            .flat_map(|(path, lines)| lines.iter().map(move |n| (path.to_string(), *n)))
            .collect()
    }

    #[test]
    fn a_case_sensitive_literal_hits_every_line_that_holds_it_as_a_substring() {
        // `Run` (line 3) has a capital; `running`, `x_run`, `run_all` and
        // `érun` hold `run` inside a longer word and count here.
        assert_eq!(
            truth("run", literal(false, false)),
            hits(&[("src/a.rs", &[1, 2, 4]), ("docs/b.txt", &[1, 2, 3, 4])])
        );
    }

    #[test]
    fn a_whole_word_literal_drops_the_hits_inside_a_longer_word() {
        // Line 2 of a.rs hits through its second `run`; `RUN run_all` does not
        // (`run_` is followed by `_`); `x_run` and `érun` have a word
        // character before; the last line of b.txt hits through its second
        // `run`.
        assert_eq!(
            truth("run", literal(false, true)),
            hits(&[("src/a.rs", &[1, 2]), ("docs/b.txt", &[2, 4])])
        );
    }

    #[test]
    fn a_case_insensitive_literal_adds_the_capitalised_lines() {
        assert_eq!(
            truth("run", literal(true, false)),
            hits(&[("src/a.rs", &[1, 2, 3, 4]), ("docs/b.txt", &[1, 2, 3, 4])])
        );
    }

    #[test]
    fn a_case_insensitive_whole_word_literal_keeps_the_capitalised_words() {
        assert_eq!(
            truth("run", literal(true, true)),
            hits(&[("src/a.rs", &[1, 2, 3, 4]), ("docs/b.txt", &[2, 4])])
        );
    }

    #[test]
    fn case_folding_is_unicode() {
        assert_eq!(
            truth("\u{c9}RUN", literal(true, false)),
            hits(&[("docs/b.txt", &[3, 4])])
        );
        assert!(truth("\u{c9}RUN", literal(false, false)).is_empty());
    }

    #[test]
    fn an_empty_match_regex_hits_every_line_and_no_line_past_the_last() {
        // a.rs has 5 lines (the last one empty) and no 6th; blank.txt has its
        // one empty line; empty.txt has none.
        assert_eq!(
            truth("", regex_mode(false, false)),
            hits(&[
                ("src/a.rs", &[1, 2, 3, 4, 5]),
                ("docs/b.txt", &[1, 2, 3, 4]),
                ("blank.txt", &[1])
            ])
        );
        assert_eq!(
            truth("x*", regex_mode(false, false)),
            truth("", regex_mode(false, false)),
            "a pattern that can match nothing also matches every line"
        );
    }

    #[test]
    fn a_regex_with_alternation_and_anchors_hits_the_anchored_lines() {
        assert_eq!(
            truth("^(fn|let) |time$", regex_mode(false, false)),
            hits(&[("src/a.rs", &[1, 2]), ("docs/b.txt", &[2])])
        );
    }

    #[test]
    fn a_whole_word_regex_judges_the_match_not_the_bare_literal() {
        // Only `running` (line 2 of a.rs) matches `run[a-z]*ing`, and it is a
        // whole word there.
        assert_eq!(
            truth("run[a-z]*ing", regex_mode(false, true)),
            hits(&[("src/a.rs", &[2])])
        );
    }

    #[test]
    fn smart_case_is_insensitive_only_for_a_pattern_without_an_uppercase_character() {
        for (pattern, ignore_case, smart_case, want) in [
            ("run", false, false, false),
            ("run", true, false, true),
            ("run", false, true, true),
            ("Run", false, true, false),
            ("run_9", false, true, true),
            ("r\u{e9}", false, true, true),
            ("r\u{c9}", false, true, false),
            ("", false, true, true),
            // `-i` wins over `-S`.
            ("Run", true, true, true),
        ] {
            assert_eq!(
                is_case_insensitive(pattern, ignore_case, smart_case),
                want,
                "{pattern:?} i={ignore_case} S={smart_case}"
            );
        }
    }

    #[test]
    fn an_empty_literal_and_a_broken_regex_are_refused() {
        assert!(LineQuery::new("", literal(false, false)).is_err());
        assert!(LineQuery::new("", literal(true, true)).is_err());
        let err = LineQuery::new("(", regex_mode(false, false)).unwrap_err();
        assert!(err.to_string().contains("\"(\""), "{err}");
    }

    #[test]
    fn a_whole_word_empty_regex_needs_a_non_word_character_on_both_sides() {
        let q = lq("", regex_mode(false, true));
        for line in ["", " ", "a  b", "-"] {
            assert!(q.matches_line(line), "{line:?}");
        }
        // Every gap of these touches a word character; the gap at the end of
        // the line is tried too.
        for line in ["abc", "a b", "a-b"] {
            assert!(!q.matches_line(line), "{line:?}");
        }
    }

    #[test]
    fn a_later_overlapping_match_can_be_the_whole_word() {
        // `a-a` at 1 has `x` before it; the overlapping `a-a` at 3 does not.
        for mode in [
            literal(false, true),
            literal(true, true),
            regex_mode(false, true),
        ] {
            assert!(lq("a-a", mode).matches_line("xa-a-a"), "{mode:?}");
            assert!(!lq("a-a", mode).matches_line("xa-a-ax"), "{mode:?}");
        }
    }

    #[test]
    fn a_regex_anchor_stays_at_the_line_start_under_the_whole_word_rule() {
        // `^.` matches `-` at 0, which has a word character after it, and
        // matches nowhere else. (Run on the slice `a-` it would match `a`, a
        // whole word between `-` and `-`.)
        assert!(!lq("^.", regex_mode(false, true)).matches_line("-a-"));
    }

    /// Assert each `(line, expected)` pair against `query.matches_line`.
    fn assert_lines(query: &LineQuery, table: &[(&str, bool)]) {
        for &(line, expected) in table {
            assert_eq!(query.matches_line(line), expected, "line {line:?}");
        }
    }

    // The next four tables are frozen from `rg -nw` (ripgrep 15.2.0) over
    // these lines. They were not derived by running the oracle.

    #[test]
    fn a_whole_word_pattern_that_starts_with_a_non_word_character_reads_the_character_before_it() {
        // `rg -nwF -e '-foo'`: the rule reads the character before the match,
        // not the first character of the pattern.
        assert_lines(
            &lq("-foo", literal(false, true)),
            &[
                ("-foo", true),
                ("a -foo b", true),
                ("x-foo", false),
                ("-foobar", false),
                ("-foo_", false),
                ("-foo-", true),
                (".-foo", true),
            ],
        );
    }

    #[test]
    fn a_whole_word_pattern_that_ends_with_a_non_word_character_reads_the_character_after_it() {
        // `rg -nwF -e 'foo('`.
        assert_lines(
            &lq("foo(", literal(false, true)),
            &[
                ("foo(", true),
                ("foo(x", false),
                ("a foo( b", true),
                ("xfoo(", false),
                ("foo(1)", false),
                ("foo( ", true),
                ("(foo(", true),
            ],
        );
    }

    #[test]
    fn a_whole_word_alternation_may_take_its_longer_branch() {
        // `rg -nw 'foo|foobar'`: `foo` fails the rule at the start of
        // `foobar`, and the longer branch is still tried.
        assert_lines(
            &lq("foo|foobar", regex_mode(false, true)),
            &[
                ("foobar", true),
                ("foo", true),
                ("foo bar", true),
                ("xfoo foo_", false),
            ],
        );
        // `rg -nwF 'foo|foobar'` reads the bar as text.
        assert_lines(
            &lq("foo|foobar", literal(false, true)),
            &[("foobar", false), ("x foo|foobar y", true)],
        );
    }

    #[test]
    fn a_whole_word_reads_the_word_characters_of_rg() {
        // `rg -nwF -e cafe`: letters, digits, marks, connector punctuation and
        // join controls are word characters. `git grep -nwF cafe` reads each
        // byte from 0x80 up as a non-word character and so differs on the
        // non-ASCII rows.
        assert_lines(
            &lq("cafe", literal(false, true)),
            &[
                ("caf\u{e9} cafe!", true),
                ("cafe", true),
                ("cafe\u{e9}", false),
                ("cafe\u{663}", false),
                ("cafe\u{301}", false),
                ("cafe\u{203f}", false),
                ("cafe\u{200d}", false),
                ("\u{e9}_cafe", false),
            ],
        );
    }

    #[test]
    fn every_pattern_mode_reads_the_same_word_characters() {
        // One wrapper serves all modes. These rows follow from the `regex`
        // crate's `\w`; they are not frozen from `rg`.
        for mode in [literal(true, true), regex_mode(false, true)] {
            assert_lines(
                &lq("cafe", mode),
                &[
                    ("cafe!", true),
                    ("cafe\u{301}", false),
                    ("\u{203f}cafe", false),
                ],
            );
        }
    }

    #[test]
    fn a_whole_word_regex_that_does_not_compile_alone_is_refused() {
        // `a)(b` closes and opens a group. Wrapped, it would read as the valid
        // `(?:a)(b)`, so the pattern is compiled alone first.
        let err = LineQuery::new("a)(b", regex_mode(false, true)).unwrap_err();
        assert!(err.to_string().contains("\"a)(b\""), "{err}");
    }

    #[test]
    fn a_whole_word_extended_regex_may_end_in_a_comment() {
        // In `(?x)` mode a `#` comment runs to the end of the line, and the
        // wrapper must not close its group inside it. This row follows from
        // the `regex` crate's syntax; it is not frozen from `rg`.
        let q = lq("(?x) foo # the word", regex_mode(false, true));
        assert_lines(&q, &[("a foo b", true), ("afoo b", false)]);
    }

    #[test]
    fn line_numbers_count_newlines_and_keep_carriage_returns() {
        // Line 1 of b.txt is `x_run y\r`: `\r` is not a word character, so
        // `y` is a whole word there.
        assert_eq!(
            truth("y", literal(false, true)),
            hits(&[("docs/b.txt", &[1])])
        );
    }

    // --- the rival simulation ----------------------------------------------------

    #[test]
    fn simulated_rg_word_gives_the_frozen_bytes_of_the_fixture() {
        // Files come in `rg --sort path` order (blank.txt, docs/, empty.txt,
        // src/). The four whole-word lines are 22, 23, 23 and 32 bytes
        // (`é` is 2 bytes).
        let sim = simulate_rg_word(LINE_FIXTURE, "run").unwrap();
        assert_eq!(
            String::from_utf8(sim.output().to_vec()).unwrap(),
            "docs/b.txt:2:run-time\n\
             docs/b.txt:4:\u{e9}run run\n\
             src/a.rs:1:fn run() {}\n\
             src/a.rs:2:let running = run();\n"
        );
        assert_eq!(sim.total_bytes(), 100);
        let ends: Vec<usize> = sim.lines().iter().map(|l| l.end).collect();
        assert_eq!(ends, [22, 45, 68, 100]);
        assert_eq!(sim.bytes_through("docs/b.txt", 4), Some(45));
        assert_eq!(sim.bytes_through("src/a.rs", 2), Some(100));
        assert_eq!(
            sim.bytes_through("src/a.rs", 4),
            None,
            "`run_all` is not the word `run`"
        );
    }

    #[test]
    fn simulated_rg_word_keeps_carriage_returns_and_terminates_the_last_line() {
        let sim = simulate_rg_word([("w.rs", "foo\r\nbar foo")], "foo").unwrap();
        assert_eq!(sim.output(), b"w.rs:1:foo\r\nw.rs:2:bar foo\n");
    }

    #[test]
    fn simulated_rg_word_is_never_larger_than_the_substring_simulation() {
        let word = simulate_rg_word(LINE_FIXTURE, "run").unwrap();
        let fixed = simulate_rg_fixed(LINE_FIXTURE, "run");
        assert!(word.total_bytes() < fixed.total_bytes());
        assert!(
            word.lines()
                .iter()
                .all(|l| fixed.bytes_through(&l.path, l.line).is_some())
        );
    }

    #[test]
    fn simulated_rg_word_refuses_an_empty_word() {
        assert!(simulate_rg_word(LINE_FIXTURE, "").is_err());
    }
}
