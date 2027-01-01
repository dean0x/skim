//! Flag parsing of `skim search`.
//!
//! The flag set is closed. A flag outside it, a removed flag and a flag of
//! another tool (`rg`) are refused with exit 2 and are never forwarded to a
//! program. Parsing reads no file and starts no process: every usage error is
//! found before the scan starts.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::LazyLock;

use regex::Regex;

use super::matcher::CaseMode;
use super::rank::MAX_WORDS;
use super::roles::definition_words;
use crate::output::shown_text;

/// Largest `-C` value.
pub(super) const MAX_CONTEXT: usize = 100;

/// Largest `--limit` value.
pub(in crate::cmd) const MAX_LIMIT: usize = 1_000_000;

/// Largest `--tokens` value.
const MAX_TOKENS: u64 = 10_000_000;

/// Most `-g` and `-t` values together.
pub(super) const MAX_FILTERS: usize = 64;

/// Exit code of every usage error.
pub(in crate::cmd) const USAGE_EXIT_CODE: u8 = 2;

/// Flags that `skim search` no longer accepts, each with the advice that
/// replaces it.
///
/// A removed flag is refused during flag parsing, before any file is read or
/// written. The refusal prints one line on stderr and nothing on stdout.
const REMOVED_FLAGS: [(&str, &str); 15] = [
    ("--ast", "use ast-grep for structural search"),
    ("--hot", "use skim heatmap for churn and fix density"),
    ("--cold", "use skim heatmap for churn and fix density"),
    ("--risky", "use skim heatmap for churn and fix density"),
    (
        "--blast-radius",
        "use skim heatmap, or git log --name-only -- FILE, for co-change",
    ),
    ("--weights", "there is no fused ranking"),
    ("--phrase", "use -F 'exact words' or -E for a regex"),
    ("--near", "use -F 'exact words' or -E for a regex"),
    ("--build", NO_INDEX_ADVICE),
    ("--rebuild", NO_INDEX_ADVICE),
    ("--update", NO_INDEX_ADVICE),
    ("--stats", NO_INDEX_ADVICE),
    ("--install-hooks", OLD_HOOKS_ADVICE),
    ("--remove-hooks", OLD_HOOKS_ADVICE),
    ("--lang", "use -t TYPE"),
];

/// The advice for the commands of the old index.
const NO_INDEX_ADVICE: &str = "skim search has no index; each query reads the files";

/// The advice for the commands that managed the old search git hooks.
const OLD_HOOKS_ADVICE: &str = "skim init and skim init --uninstall remove old search hooks";

/// The refusal for `-j`, which the old query form read as `--json`.
const REMOVED_SHORT_JSON: &str = "-j was removed in 3.0.0; use --json";

/// The refusal message for `arg` when it names a removed flag, in the bare
/// (`--ast`) or the attached-value (`--ast=x`) form, without the program
/// prefix.
///
/// The message quotes the flag name from the table, never the argument text, so
/// an attached value cannot reach the terminal.
pub(super) fn removed_flag_message(arg: &str) -> Option<String> {
    if arg == "-j" {
        return Some(REMOVED_SHORT_JSON.to_owned());
    }
    REMOVED_FLAGS.iter().find_map(|(flag, advice)| {
        let is_flag = arg == *flag
            || arg
                .strip_prefix(flag)
                .is_some_and(|rest| rest.starts_with('='));
        is_flag.then(|| format!("{flag} was removed in 3.0.0; {advice}"))
    })
}

/// A usage error. Its text is the message without the program prefix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::cmd) struct UsageError(String);

impl UsageError {
    pub(in crate::cmd) fn new(message: impl Into<String>) -> Self {
        UsageError(message.into())
    }

    /// The message without the command prefix.
    pub(in crate::cmd) fn message(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for UsageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "skim search: {}", self.0)
    }
}

impl std::error::Error for UsageError {}

/// How the pattern argument is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum QueryShape {
    /// One pattern: the labelled view.
    Pattern {
        text: String,
        /// A bare identifier: a hit inside a longer identifier is `partial`,
        /// and the default view lists the calls and refs only.
        identifier: bool,
    },
    /// Several plain words: the word view.
    Words(WordQuery),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum WordQuery {
    /// An explicit case, boundary or definition rule keeps the original words.
    Legacy(Vec<String>),
    /// The default matches only the counted words, without case.
    Counted {
        words: Vec<String>,
        typed: TypedWords,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TypedWords {
    /// The original distinct words fit the exact group.
    Exact(Vec<String>),
    /// The original parser would refuse this list, so there is no exact group.
    TooMany(Vec<String>),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum WordRule {
    Legacy,
    Counted,
}

impl WordRule {
    pub(super) fn for_flags(case_flag: bool, word: bool, def: bool) -> Self {
        if case_flag || word || def {
            Self::Legacy
        } else {
            Self::Counted
        }
    }
}

/// What `-l` and `-c` ask for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ListMode {
    /// The lines (the default).
    Lines,
    /// `-l`: the paths.
    Files,
    /// `-c`: `path:count`.
    Counts,
}

/// The flags of one query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct QueryFlags {
    pub(super) shape: QueryShape,
    pub(super) case: CaseMode,
    pub(super) word: bool,
    pub(super) regex: bool,
    pub(super) globs: Vec<String>,
    pub(super) types: Vec<String>,
    pub(super) list: ListMode,
    pub(super) context: usize,
    pub(super) all: bool,
    pub(super) full: bool,
    pub(super) def: bool,
    pub(super) json: bool,
    pub(super) limit: Option<usize>,
    pub(super) tokens: Option<usize>,
    pub(super) offset: usize,
    pub(super) root: Option<PathBuf>,
}

/// What the command line asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SearchAction {
    /// Print the help text.
    Help,
    /// Refuse a removed flag: print the message on stderr and exit 2. The
    /// message has no program prefix.
    Removed(String),
    /// Search.
    Query(Box<QueryFlags>),
}

/// Whether the arguments ask for JSON output, whatever else is wrong with
/// them. A usage error then prints a JSON error object.
pub(in crate::cmd) fn wants_json(args: &[String]) -> bool {
    args.iter()
        .take_while(|a| a.as_str() != "--")
        .any(|a| a == "--json")
}

/// A flag that takes a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ValueFlag {
    Glob,
    Type,
    Context,
    Limit,
    Tokens,
    Offset,
    Root,
}

impl ValueFlag {
    pub(super) fn from_long(name: &str) -> Option<Self> {
        match name {
            "glob" => Some(ValueFlag::Glob),
            "type" => Some(ValueFlag::Type),
            "context" => Some(ValueFlag::Context),
            "limit" => Some(ValueFlag::Limit),
            "tokens" => Some(ValueFlag::Tokens),
            "offset" => Some(ValueFlag::Offset),
            "root" => Some(ValueFlag::Root),
            _ => None,
        }
    }

    pub(super) fn from_short(letter: char) -> Option<Self> {
        match letter {
            'g' => Some(ValueFlag::Glob),
            't' => Some(ValueFlag::Type),
            'C' => Some(ValueFlag::Context),
            _ => None,
        }
    }

    /// The spelling the messages use.
    fn name(self) -> &'static str {
        match self {
            ValueFlag::Glob => "-g",
            ValueFlag::Type => "-t",
            ValueFlag::Context => "-C",
            ValueFlag::Limit => "--limit",
            ValueFlag::Tokens => "--tokens",
            ValueFlag::Offset => "--offset",
            ValueFlag::Root => "--root",
        }
    }
}

/// A flag that takes no value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SwitchFlag {
    IgnoreCase,
    SmartCase,
    Word,
    Fixed,
    Regex,
    Files,
    Count,
    LineNumber,
    All,
    Full,
    Def,
    Json,
}

impl SwitchFlag {
    pub(super) fn from_long(name: &str) -> Option<Self> {
        match name {
            "ignore-case" => Some(SwitchFlag::IgnoreCase),
            "smart-case" => Some(SwitchFlag::SmartCase),
            "word-regexp" => Some(SwitchFlag::Word),
            "fixed-strings" => Some(SwitchFlag::Fixed),
            "regex" => Some(SwitchFlag::Regex),
            "files-with-matches" => Some(SwitchFlag::Files),
            "count" => Some(SwitchFlag::Count),
            "line-number" => Some(SwitchFlag::LineNumber),
            "all" => Some(SwitchFlag::All),
            "full" => Some(SwitchFlag::Full),
            "def" => Some(SwitchFlag::Def),
            "json" => Some(SwitchFlag::Json),
            _ => None,
        }
    }

    pub(super) fn from_short(letter: char) -> Option<Self> {
        match letter {
            'i' => Some(SwitchFlag::IgnoreCase),
            'S' => Some(SwitchFlag::SmartCase),
            'w' => Some(SwitchFlag::Word),
            'F' => Some(SwitchFlag::Fixed),
            'E' => Some(SwitchFlag::Regex),
            'l' => Some(SwitchFlag::Files),
            'c' => Some(SwitchFlag::Count),
            'n' => Some(SwitchFlag::LineNumber),
            _ => None,
        }
    }
}

/// The flags read so far.
#[derive(Debug, Default)]
struct Draft {
    pattern: Option<String>,
    ignore_case: bool,
    smart_case: bool,
    word: bool,
    fixed: bool,
    regex: bool,
    files: bool,
    count: bool,
    all: bool,
    full: bool,
    def: bool,
    json: bool,
    context: Option<usize>,
    limit: Option<usize>,
    tokens: Option<usize>,
    offset: Option<usize>,
    root: Option<PathBuf>,
    globs: Vec<String>,
    types: Vec<String>,
}

/// Parse the arguments after `skim search`.
///
/// Flags are read from left to right and the first problem ends the parse: a
/// removed flag, an unknown flag, a bad value, a second pattern. `-h` and
/// `--help` end it with the help action. Everything after a bare `--` is the
/// pattern.
///
/// # Errors
///
/// [`UsageError`] for an unknown flag, a missing or bad value, a second
/// pattern, a missing pattern, an empty pattern, more than [`MAX_WORDS`] words,
/// more than [`MAX_FILTERS`] filters, or a conflict between flags.
pub(super) fn parse_flags(args: &[String]) -> Result<SearchAction, UsageError> {
    if args.is_empty() {
        return Ok(SearchAction::Help);
    }
    let mut draft = Draft::default();
    let mut flags_open = true;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if !flags_open || !arg.starts_with('-') || arg == "-" {
            let previous = i.checked_sub(1).map(|p| args[p].as_str());
            draft.positional(arg, previous)?;
            i += 1;
        } else if arg == "--" {
            flags_open = false;
            i += 1;
        } else if arg == "-h" || arg == "--help" {
            return Ok(SearchAction::Help);
        } else if let Some(message) = removed_flag_message(arg) {
            return Ok(SearchAction::Removed(message));
        } else {
            i += draft.flag(arg, args.get(i + 1).map(String::as_str))?;
        }
    }
    draft.finish()
}

/// The error of a flag that this tool does not know.
fn unknown_flag(arg: &str) -> UsageError {
    UsageError::new(format!(
        "unknown flag {arg:?}; skim search --help lists the flags"
    ))
}

/// Parse a whole number for a flag within `min..=max`, inclusive.
pub(in crate::cmd) fn parse_number(
    flag: &str,
    raw: &str,
    min: u64,
    max: u64,
) -> Result<u64, UsageError> {
    debug_assert!(min <= max);
    match raw.parse::<u64>() {
        Ok(n) if (min..=max).contains(&n) => Ok(n),
        _ => Err(UsageError::new(format!(
            "{flag} needs a whole number from {min} to {max}, got {raw:?}"
        ))),
    }
}

/// Most bytes of an extra argument that the one-pattern message shows.
const SHOWN_ARGUMENT_BYTES: usize = 64;

/// The text of an extra argument as the one-pattern message shows it.
///
/// The argument is cut to the most whole characters that fit in
/// [`SHOWN_ARGUMENT_BYTES`] bytes. Then it gets Debug quotes, which escape the
/// quote, the backslash and every control, format or invisible character.
/// Last, [`shown_text`] adds the marker `…[+N bytes]` with the exact number of
/// source bytes that the cut hid.
///
/// Only the ASCII quote is the delimiter. A look-alike quote character, for
/// example U+201D or U+FF02, prints as it is.
///
/// The order matters. `escape_text` inside `shown_text` changes nothing in
/// Debug output, so `shown_text` adds only the marker. A cut after the escape
/// would count escape bytes and could split an escape. Escaping again after
/// Debug would double the backslashes.
fn shown_argument(arg: &str) -> String {
    let mut end = arg.len().min(SHOWN_ARGUMENT_BYTES);
    while !arg.is_char_boundary(end) {
        end -= 1;
    }
    let hidden = u32::try_from(arg.len() - end).unwrap_or(u32::MAX);
    shown_text(&format!("{:?}", &arg[..end]), hidden, false)
}

impl Draft {
    /// Record a positional argument: the pattern.
    ///
    /// Every extra argument is an error, and the text depends on the argument:
    /// - a number after `-n` and a repeated subcommand word get fixed text that
    ///   never echoes the argument;
    /// - any other extra argument is shown once, in [`shown_argument`] form
    ///   (at most [`SHOWN_ARGUMENT_BYTES`] bytes, cut on a character boundary
    ///   before the escape, in Debug quotes, with the byte-cut marker after the
    ///   closing quote).
    ///
    /// The remedy here is fixed text. When `suggest` can build a command that
    /// runs, the caller adds it after this message.
    fn positional(&mut self, arg: &str, previous: Option<&str>) -> Result<(), UsageError> {
        if self.pattern.is_none() {
            self.pattern = Some(arg.to_owned());
            return Ok(());
        }
        if previous == Some("-n") && !arg.is_empty() && arg.bytes().all(|b| b.is_ascii_digit()) {
            return Err(UsageError::new(
                "-n no longer sets the limit; use --limit N",
            ));
        }
        if self.pattern.as_deref() == Some("search") {
            return Err(UsageError::new(
                "one pattern only; \"search\" is the subcommand, drop it",
            ));
        }
        Err(UsageError::new(format!(
            "one pattern only and no path; extra argument {}; quote words as one argument; \
             choose files with --root DIR and -g GLOB",
            shown_argument(arg)
        )))
    }

    /// Read the flag `arg` (and its value, which may be `next`). Returns how
    /// many arguments the flag used.
    fn flag(&mut self, arg: &str, next: Option<&str>) -> Result<usize, UsageError> {
        if let Some(body) = arg.strip_prefix("--") {
            return self.long_flag(arg, body, next);
        }
        self.short_group(arg, next)
    }

    fn long_flag(
        &mut self,
        arg: &str,
        body: &str,
        next: Option<&str>,
    ) -> Result<usize, UsageError> {
        let (name, attached) = match body.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (body, None),
        };
        if let Some(flag) = ValueFlag::from_long(name) {
            return match attached {
                Some(value) => self.set_value(flag, value).map(|()| 1),
                None => {
                    let value = take_value(flag, next)?;
                    self.set_value(flag, value).map(|()| 2)
                }
            };
        }
        if let Some(flag) = SwitchFlag::from_long(name) {
            if attached.is_some() {
                return Err(UsageError::new(format!("{arg:?} takes no value")));
            }
            self.set_switch(flag);
            return Ok(1);
        }
        Err(unknown_flag(arg))
    }

    /// A group of short flags such as `-iwF` or `-C3`. A value flag ends the
    /// group: the rest of the group is its value, else the next argument.
    fn short_group(&mut self, group: &str, next: Option<&str>) -> Result<usize, UsageError> {
        let letters = &group[1..];
        for (at, letter) in letters.char_indices() {
            if let Some(flag) = SwitchFlag::from_short(letter) {
                self.set_switch(flag);
            } else if let Some(flag) = ValueFlag::from_short(letter) {
                let rest = &letters[at + letter.len_utf8()..];
                if rest.is_empty() {
                    let value = take_value(flag, next)?;
                    self.set_value(flag, value)?;
                    return Ok(2);
                }
                self.set_value(flag, rest)?;
                return Ok(1);
            } else {
                return Err(unknown_flag(group));
            }
        }
        Ok(1)
    }

    fn set_switch(&mut self, flag: SwitchFlag) {
        match flag {
            SwitchFlag::IgnoreCase => self.ignore_case = true,
            SwitchFlag::SmartCase => self.smart_case = true,
            SwitchFlag::Word => self.word = true,
            SwitchFlag::Fixed => self.fixed = true,
            SwitchFlag::Regex => self.regex = true,
            SwitchFlag::Files => self.files = true,
            SwitchFlag::Count => self.count = true,
            SwitchFlag::LineNumber => {}
            SwitchFlag::All => self.all = true,
            SwitchFlag::Full => self.full = true,
            SwitchFlag::Def => self.def = true,
            SwitchFlag::Json => self.json = true,
        }
    }

    fn set_value(&mut self, flag: ValueFlag, value: &str) -> Result<(), UsageError> {
        match flag {
            ValueFlag::Glob | ValueFlag::Type => {
                if value.is_empty() {
                    return Err(UsageError::new(format!(
                        "{} needs a value that is not empty",
                        flag.name()
                    )));
                }
                if self.globs.len() + self.types.len() >= MAX_FILTERS {
                    return Err(UsageError::new(format!(
                        "at most {MAX_FILTERS} -g/-t filters"
                    )));
                }
                let list = if flag == ValueFlag::Glob {
                    &mut self.globs
                } else {
                    &mut self.types
                };
                list.push(value.to_owned());
            }
            ValueFlag::Context => {
                self.context = Some(to_usize(parse_number("-C", value, 0, MAX_CONTEXT as u64)?));
            }
            ValueFlag::Limit => {
                self.limit = Some(to_usize(parse_number(
                    "--limit",
                    value,
                    1,
                    MAX_LIMIT as u64,
                )?));
            }
            ValueFlag::Tokens => {
                self.tokens = Some(to_usize(parse_number(flag.name(), value, 1, MAX_TOKENS)?));
            }
            ValueFlag::Offset => {
                self.offset = Some(to_usize(parse_number(
                    "--offset",
                    value,
                    0,
                    u64::from(u32::MAX),
                )?));
            }
            ValueFlag::Root => {
                if value.is_empty() {
                    return Err(UsageError::new("--root needs a value that is not empty"));
                }
                self.root = Some(PathBuf::from(value));
            }
        }
        Ok(())
    }

    /// Check the conflicts and build the action.
    ///
    /// Definition text needs a bare name or a list of words with a budget.
    /// An explicit offset can hide the answer, so refuse it even at zero.
    fn finish(self) -> Result<SearchAction, UsageError> {
        let Some(pattern) = self.pattern.as_deref() else {
            return Err(UsageError::new(
                "no pattern given; skim search --help lists the flags",
            ));
        };
        if self.files && self.count {
            return Err(UsageError::new("-l and -c cannot be combined"));
        }
        if self.fixed && self.regex {
            return Err(UsageError::new("-F and -E cannot be combined"));
        }
        let list = match (self.files, self.count) {
            (true, _) => ListMode::Files,
            (_, true) => ListMode::Counts,
            _ => ListMode::Lines,
        };
        if self.tokens.is_some() {
            self.check_token_flags()?;
        }
        if self.def {
            let with = [
                ("-l", self.files),
                ("-c", self.count),
                ("-E", self.regex),
                ("-F", self.fixed),
                ("--offset", self.offset.is_some()),
            ];
            if let Some((other, _)) = with.iter().find(|(_, set)| *set) {
                return Err(UsageError::new(format!(
                    "--def cannot be combined with {other}"
                )));
            }
        }
        if list != ListMode::Lines {
            let flag = if list == ListMode::Files { "-l" } else { "-c" };
            let with = [
                ("-C", self.context.is_some()),
                ("--all", self.all),
                ("--full", self.full),
                ("--json", self.json),
            ];
            if let Some((other, _)) = with.iter().find(|(_, set)| *set) {
                return Err(UsageError::new(format!(
                    "{flag} cannot be combined with {other}"
                )));
            }
        }
        let rule = WordRule::for_flags(self.ignore_case || self.smart_case, self.word, self.def);
        let shape = query_shape(pattern, self.fixed || self.regex, rule)?;
        if self.def {
            match &shape {
                QueryShape::Words(_) if self.tokens.is_some() => {}
                QueryShape::Words(_) => {
                    return Err(UsageError::new("--def with a list of words needs --tokens"));
                }
                QueryShape::Pattern {
                    text,
                    identifier: true,
                } if text == pattern => {}
                _ => return Err(UsageError::new("--def requires a bare identifier")),
            }
        }
        // `-l` lists the files that hold all the words. A line count has no such
        // clear meaning: a line can hold one word or more.
        if list == ListMode::Counts && matches!(shape, QueryShape::Words(_)) {
            return Err(UsageError::new(
                "-c takes one pattern, not a list of words; \
                 use -F for exact words or -E for a regex",
            ));
        }
        // The word view lists at most two best lines per file and has no
        // sections, so -C, --all and --full have nothing to change there. A
        // flag that silently does nothing reads as an answer, so refuse it.
        if matches!(shape, QueryShape::Words(_)) {
            let view_flags = [
                ("-C", self.context.is_some()),
                ("--all", self.all),
                ("--full", self.full),
            ];
            if let Some((flag, _)) = view_flags.iter().find(|(_, set)| *set) {
                return Err(UsageError::new(format!(
                    "{flag} does not apply to the word view (several words in one \
                     argument); use -F for exact words or -E for a regex"
                )));
            }
        }
        let case = if self.ignore_case {
            CaseMode::Insensitive
        } else if self.smart_case {
            CaseMode::Smart
        } else {
            CaseMode::Sensitive
        };
        Ok(SearchAction::Query(Box::new(QueryFlags {
            shape,
            case,
            word: self.word,
            regex: self.regex,
            globs: self.globs,
            types: self.types,
            list,
            context: self.context.unwrap_or(0),
            all: self.all,
            full: self.full,
            def: self.def,
            json: self.json,
            limit: self.limit,
            tokens: self.tokens,
            offset: self.offset.unwrap_or(0),
            root: self.root,
        })))
    }

    /// Refuse flags that choose a different output when a budget is present.
    fn check_token_flags(&self) -> Result<(), UsageError> {
        let with = [
            ("-l", self.files),
            ("-c", self.count),
            ("-C", self.context.is_some()),
            ("--full", self.full),
            ("--offset", self.offset.is_some()),
            ("--json", self.json),
        ];
        if let Some((other, _)) = with.iter().find(|(_, set)| *set) {
            return Err(UsageError::new(format!(
                "--tokens cannot be combined with {other}"
            )));
        }
        if self.def && self.all {
            return Err(UsageError::new(
                "--def with --tokens cannot be combined with --all",
            ));
        }
        Ok(())
    }
}

/// The value of `flag` in the next argument.
fn take_value(flag: ValueFlag, next: Option<&str>) -> Result<&str, UsageError> {
    match next {
        None => Err(UsageError::new(format!("{} needs a value", flag.name()))),
        Some("-h" | "--help") => Err(UsageError::new(format!(
            "{} needs a value; to print help, run: skim search --help",
            flag.name()
        ))),
        Some(value) => Ok(value),
    }
}

/// A small number as `usize`. The numbers are bounded by the callers, so the
/// conversion cannot lose a bit on a 32-bit or 64-bit target.
fn to_usize(n: u64) -> usize {
    usize::try_from(n).unwrap_or(usize::MAX)
}

/// A bare identifier: the labelled view without `--all`.
static BARE_IDENTIFIER: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[\p{XID_Start}_$][\p{XID_Continue}$]*$").ok());

/// Whether `text` is a bare identifier.
pub(in crate::cmd) fn is_bare_identifier(text: &str) -> bool {
    BARE_IDENTIFIER.as_ref().is_some_and(|re| re.is_match(text))
}

/// Decide how the pattern argument is read.
///
/// A pattern given with `-E` or `-F` is one pattern as written. Otherwise,
/// split on ASCII whitespace and keep the first copy of each exact word.
/// Decide the shape before applying the word rules so case variants still
/// make a list, even when they count as one word.
pub(super) fn query_shape(
    pattern: &str,
    explicit: bool,
    rule: WordRule,
) -> Result<QueryShape, UsageError> {
    if pattern.is_empty() {
        return Err(UsageError::new("the pattern is empty"));
    }
    if explicit || !pattern.bytes().any(|b| b.is_ascii_whitespace()) {
        return Ok(QueryShape::Pattern {
            text: pattern.to_owned(),
            identifier: !explicit && is_bare_identifier(pattern),
        });
    }
    let mut seen = HashSet::new();
    let mut words = Vec::new();
    for part in pattern
        .split_ascii_whitespace()
        .filter(|part| seen.insert(*part))
    {
        if rule == WordRule::Legacy && words.len() == MAX_WORDS {
            return Err(UsageError::new(format!(
                "at most {MAX_WORDS} words; use -E for a longer pattern"
            )));
        }
        words.push(part);
    }
    match words.as_slice() {
        [] => Err(UsageError::new("the pattern is empty")),
        [word] => Ok(QueryShape::Pattern {
            text: (*word).to_owned(),
            identifier: is_bare_identifier(word),
        }),
        _ if rule == WordRule::Counted => counted_word_query(&words).map(QueryShape::Words),
        _ => Ok(QueryShape::Words(WordQuery::Legacy(
            words.into_iter().map(str::to_owned).collect(),
        ))),
    }
}

fn counted_word_query(typed: &[&str]) -> Result<WordQuery, UsageError> {
    let mut seen = HashSet::new();
    let distinct: Vec<&str> = typed
        .iter()
        .copied()
        .filter(|part| seen.insert(part.to_ascii_lowercase()))
        .collect();
    let words: Vec<String> = definition_words(&distinct)
        .take(MAX_WORDS + 1)
        .map(|(_, word)| word.to_owned())
        .collect();
    if words.len() > MAX_WORDS {
        return Err(UsageError::new(format!(
            "at most {MAX_WORDS} counted words; use -E for a longer pattern"
        )));
    }
    let original = typed.iter().map(|part| (*part).to_owned()).collect();
    let typed = if typed.len() <= MAX_WORDS {
        TypedWords::Exact(original)
    } else {
        TypedWords::TooMany(original)
    };
    Ok(WordQuery::Counted { words, typed })
}

/// Full `skim search` help text.
///
/// A `const` so a test can pin each flag against it.
pub(super) const SEARCH_HELP_TEXT: &str = "\
Usage: skim search [OPTIONS] PATTERN

Find where a name is defined and where it is used. Each query reads the files:
there is no index to build.

The PATTERN is a literal. It gives one of two views.
  One bare identifier  The labelled view. The definition comes first, with its
                       line range. The calls follow, each with its holder if it
                       has one. Imports, strings, comments and other lines are
                       counted (--all lists them).
                       In Rust, a plain item in a brace macro block also counts
                       (for example, cfg_rt! { }). Skim expands no macro.
                       A function variable inside a block counts as a definition
                       in TypeScript, TSX and JavaScript. It must have one name and a
                       direct arrow, function or generator value.
                       A call inside that value shows under the named function or class around it,
                       not the variable. If none holds the call, it has no holder.
                       With two or more definitions, assigned call lines show
                       (def N); N is the definition's name line. Calls must fit
                       the one definition of the name in their own file.
                       A plain call needs a free function and no import of that name.
                       A self, this or Self call needs a method.
                       Rust, TypeScript, JavaScript, Python and Go only.
                       In TypeScript, TSX and JavaScript, if the definition is a nested function
                       or a function variable inside a block, the call must be inside that block.
                       A direct function in TypeScript `declare global` has no such limit.
                       A line is assigned only if every call match fits.
                       If any call line is assigned, the clash note counts assigned and other
                       call lines, not individual calls. Other calls stay not split.
  Several words in     The word view. It ignores case and common words such as the.
  one argument         If fewer than two other words remain, all words count.
                       A file that holds only ignored words is not listed.
                       -i, -S, -w and --def turn this rule off. They also give no second list
                       and neither of the last two pointers below.
                       The page mixes two lists. It takes one file from each list in turn,
                       ten places from each. A file shows one time.
                       Then the rest of the first list follows.
                       The first list has two groups.
                       Its first group holds each word as typed, with case.
                       Its second group matches only without case and common words.
                       Each of the two groups has this order.
                       For the first five files: file kind, then a definition name
                       with two or more of the words, then a file-name word, then count.
                       From place six, full matches rank by word counts, with a penalty
                       for changelogs and generated files.
                       If fewer than 3 files of a group hold all its words, the group also
                       lists files with fewer words.
                       The second list uses only the words that count. File kind comes first.
                       Then rare words count more. A hit must start a word part.
                       It can list a file that holds only some of the words. A file that is
                       not in the first ten of the first list needs two of these words,
                       or all of them if fewer than two count.
                       In the second list only, these rank with generated files, at the end:
                       .min.js, .min.css, .po and .pot files, and all files in a folder named
                       vendor, vendored, third_party, third-party, node_modules, bower_components.
                       They stay in the results.
                       The name test ignores case and matches whole tokens.
                       Each file keeps its best name line. A name needs two query words.
                       A comment directly above a definition can add a pointer.
                       If its name line is not listed, a pointer shows it: def PATH:FIRST-LAST: NAME
                       If only the comment holds a word, the pointer lists it after doc:.
                       One more pointer can name a definition with a query word in its name
                       and two or more in its name, comment and body.
                       Another pointer can name a definition with two or more counted words
                       in its name, comment and body. It needs no word in its name.
                       A file has at most three def pointers.
                       C and C++ functions get neither of these two pointers.
                       In Python, only the docstring supplies words apart from the name,
                       but these two pointers also read the body.
                       A body above 200 lines gives no words.
                       Fields, enum variants, modules, Python variables and Go type aliases
                       do not count. C and C++ function sites require comment evidence.
                       The called-definitions block lists, by name, callable definitions
                       that listed source files call when the name holds a counted word.
                       It uses only files already parsed. It skips definitions that the page
                       shows, and every definition in a file that the first group puts there.
                       Function variables inside blocks are not link targets.
                       These are name links, not resolved calls.
Any other pattern, and every -E pattern, gives the labelled view with --all.
In Markdown, [NAME] gives the innermost section of a match.
The word view can also show the best heading. A Markdown section never prints as a body.

Use search once as the subcommand. A repeated search before another pattern exits 2:
  skim search: one pattern only; \"search\" is the subcommand, drop it

Match options:
  -i, --ignore-case       Ignore case
  -S, --smart-case        Ignore case when the pattern has no uppercase letter
                          (-i wins over -S).
                          The default is case sensitive, except for a list of words.
  -w, --word-regexp       Match whole words only
  -F, --fixed-strings     Read the pattern as a literal (the default)
  -E, --regex             Read the pattern as a regular expression

Which files:
  -g, --glob GLOB         Keep the files whose repo-relative path fits GLOB.
                          Repeat the flag; a leading ! leaves the files out.
  -t, --type TYPE         Keep the files of a type (as rg: rust, py, ts, ...)
  --root DIR              Search DIR (default: the repository that holds the
                          current folder, else the current folder)
  Every tracked text file is searched, and so is every untracked file that the
  ignore files allow. Tracked files are searched also when they are hidden or
  may hold secrets (.env, key files): use -g '!NAME' to leave them out.
  Tracked secret files are searched. --def and --def --tokens N can print
  definition bodies from them, within the line and byte limits.
  A later release can change this default. One function and one constant in
  the source set it.
  A file that is binary, not UTF-8, above 5 MiB, unreadable, missing, a link,
  or outside the root is counted under \"left out\" in the last line.

Output:
  -l, --files-with-matches  Print the paths, in path order
                          For a list of words: the files that hold all the words
                          that count. If no file holds all, the exit code is 1.
  -c, --count             Print path:count, in path order
                          It takes one pattern, not a list of words.
                          -l and -c list every file: --limit and --offset do
                          not apply. They cannot be used with -C, --all, --full
                          or --json.
  -C, --context N         Print N lines around each line (0 to 100)
  --all                   List every section
  --full                  Print the text of every line, also in a long section
                          -C, --all and --full apply to the labelled view
                          only. The word view exits 2 with them.
  --def                   Print the body of one definition for a bare identifier
                          If the definitions are in different files, use -g FILE.
                          If one file has several, use skim FILE --symbol NAME.
                          For a list of words, --def needs --tokens N.
                          --def --tokens N prints whole bodies that fit.
                          It tries all equal best names first, then all equal comment answers.
                          A note names up to three bodies left out and counts the rest.
  --tokens N              Set a limit of N cl100k tokens (1 to 10000000).
                          This is an estimate. Other tokenizers count differently.
                          Cannot be used with -l, -c, -C, --full, --offset or --json.
                          With --def and --tokens, --all is not allowed.
  --json                  Print one JSON object on one line
  --limit N               List the first N files in rank order (1 to 1000000)
  --offset N              Skip the first N files
  -n, --line-number       Accepted and ignored: line numbers always print
  -h, --help              Print this help
  --                      End of flags. The next argument is the pattern.

Exit codes: 0 a line matched, 1 no line matched, 2 an error.

Removed flags (each exits 2 and names its replacement):
  --ast                       Use ast-grep for structural search
  --hot, --cold, --risky      Use skim heatmap for churn and fix density
  --blast-radius              Use skim heatmap, or git log --name-only -- FILE
  --weights                   There is no fused ranking
  --phrase, --near            Use -F 'exact words' or -E for a regex
  --build, --rebuild,         There is no index; each query reads the files
  --update, --stats
  --install-hooks,            Use skim init and skim init --uninstall to remove
  --remove-hooks              old search hooks
  --lang                      Use -t TYPE
  -j                          Use --json

Examples:
  skim search launchWorker                 Definition, calls, counts
  skim search 'temporal staleness check'   Ranked files that hold the words
  skim search -E 'fn \\w+_test' -t rust    A regex, Rust files only
  skim search -l TODO -g '!vendor'         Paths only, without vendor";

#[cfg(test)]
#[path = "args_tests.rs"]
mod tests;
