//! The corrected command that a usage error of `skim search` prints.
//!
//! The command is built from the arguments of the user, and only for the
//! mistakes in this list:
//! - a path after the pattern (the `rg PATTERN PATH` form);
//! - `-c` with a list of words, or `-l` with a list of words and `--def`;
//! - `-l` or `-c` with `--all`, `--full`, `-C` or `--tokens`;
//! - `--def` with a list of words and no `--tokens`;
//! - a flag of `skim FILE`, for example `--max-lines`.
//!
//! A wrong command is worse than no command. So skim parses the corrected
//! arguments again, compiles the pattern and the filters, and checks that a
//! path names files that the search reads. When one check fails, there is no
//! command and the error keeps its text. Nothing here searches a file or
//! changes what a flag means.

use std::path::{Path, PathBuf};

use super::args::{
    QueryFlags, QueryShape, SearchAction, SwitchFlag, ValueFlag, WordRule, parse_flags, query_shape,
};
use super::filter::PathFilter;
use super::gitdir::{RootRules, SEARCH_ROOT_WORDS, resolve_scan_root};
use super::universe::first_listed;
use crate::output::shell_command;

/// The end of the usage error of `args`: a short note for each change that
/// needs one, then the command. `None` when skim cannot build a command that
/// runs.
pub(super) fn correction(args: &[String]) -> Option<String> {
    let cwd = std::env::current_dir().ok()?.canonicalize().ok()?;
    correction_in(args, &cwd, &RootRules::from_env())
}

/// [`correction`] for the canonical folder `cwd` under `rules`.
fn correction_in(args: &[String], cwd: &Path, rules: &RootRules) -> Option<String> {
    let mut line = CommandLine::read(args)?;
    let mut parts = Vec::new();
    parts.extend(line.drop_view_flags());
    line.add_def_word_budget();
    parts.extend(line.fix_list_flags()?);
    line.place_paths(cwd, rules)?;

    let argv = line.argv();
    let flags = parsed_query(&argv)?;
    let root = resolve_scan_root(flags.root.as_deref(), cwd, rules, &SEARCH_ROOT_WORDS).ok()?;
    PathFilter::new(&root.path, &flags.globs, &flags.types).ok()?;
    super::build_query(&flags).ok()?;

    let command = shell_command(&["skim", "search"], &argv)?;
    parts.push("run: ");
    Some(format!("{}{command}", parts.join("; ")))
}

/// The query of `argv`, or `None` when it is not a valid query.
fn parsed_query(argv: &[String]) -> Option<Box<QueryFlags>> {
    match parse_flags(argv) {
        Ok(SearchAction::Query(flags)) => Some(flags),
        Ok(SearchAction::Help | SearchAction::Removed(_)) | Err(_) => None,
    }
}

// ============================================================================
// The command line in parts
// ============================================================================

/// What one part of the command line is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Switch(SwitchFlag),
    Value(ValueFlag),
    /// A flag of `skim FILE` that sets a view or a budget.
    ViewFlag {
        budget: bool,
    },
    /// The bare `--`.
    End,
    Pattern,
    /// A positional argument after the pattern.
    Extra,
}

/// One flag with its value, or one positional argument.
#[derive(Debug, Clone)]
struct Part {
    kind: Kind,
    /// The argument as typed. For a short flag: the letter, and an attached
    /// value.
    text: String,
    /// The value, when it is an argument of its own.
    value: Option<String>,
    /// The index of the argument that a short flag came from, so that the
    /// letters of one group print as one group again.
    group: Option<usize>,
}

impl Part {
    fn whole(kind: Kind, text: &str, value: Option<&String>) -> Self {
        Part {
            kind,
            text: text.to_owned(),
            value: value.cloned(),
            group: None,
        }
    }
}

/// The budget in a corrected `--def` query with a list of words.
const DEFAULT_DEF_TOKENS: usize = 1500;
const TOKENS: Kind = Kind::Value(ValueFlag::Tokens);
const FILES: Kind = Kind::Switch(SwitchFlag::Files);
const COUNT: Kind = Kind::Switch(SwitchFlag::Count);

/// The flags of `skim FILE` that a search has no use for, with the kind of the
/// value of each.
const VIEW_FLAGS: [(&str, ViewValue); 4] = [
    ("--max-lines", ViewValue::Number),
    ("--last-lines", ViewValue::Number),
    ("--mode", ViewValue::Mode),
    ("--line-numbers", ViewValue::None),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ViewValue {
    Number,
    Mode,
    None,
}

impl ViewValue {
    /// Whether `text` is a value of this kind, and not the pattern.
    fn accepts(self, text: &str) -> bool {
        const MODES: [&str; 6] = [
            "structure",
            "signatures",
            "types",
            "minimal",
            "pseudo",
            "full",
        ];
        match self {
            ViewValue::Number => text.parse::<u64>().is_ok(),
            ViewValue::Mode => MODES.contains(&text),
            ViewValue::None => false,
        }
    }
}

struct CommandLine {
    parts: Vec<Part>,
}

impl CommandLine {
    /// Read `args` as [`parse_flags`] does. `None` for a flag that is neither
    /// a search flag nor a view flag, and for a view flag with a value that
    /// can be the pattern.
    fn read(args: &[String]) -> Option<Self> {
        let mut parts = Vec::with_capacity(args.len());
        let mut flags_open = true;
        let mut pattern_seen = false;
        let mut i = 0;
        while i < args.len() {
            let arg = args[i].as_str();
            let next = args.get(i + 1);
            let used = if !flags_open || !arg.starts_with('-') || arg == "-" {
                // `-n 20`: the message names --limit, so 20 is not a path.
                let after_n = i.checked_sub(1).is_some_and(|p| args[p] == "-n");
                if pattern_seen && after_n && arg.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                let kind = if pattern_seen {
                    Kind::Extra
                } else {
                    Kind::Pattern
                };
                pattern_seen = true;
                parts.push(Part::whole(kind, arg, None));
                1
            } else if arg == "--" {
                flags_open = false;
                parts.push(Part::whole(Kind::End, arg, None));
                1
            } else if arg.starts_with("--") {
                let part = read_long(arg, next)?;
                let used = 1 + usize::from(part.value.is_some());
                parts.push(part);
                used
            } else {
                read_group(&arg[1..], next, i, &mut parts)?
            };
            i += used;
        }
        Some(CommandLine { parts })
    }

    /// The arguments without the extra positional ones.
    fn argv(&self) -> Vec<String> {
        self.argv_without(&[])
    }

    /// The arguments without the extra positional ones or the given flags.
    fn argv_without(&self, kinds: &[Kind]) -> Vec<String> {
        let mut argv: Vec<String> = Vec::with_capacity(self.parts.len() * 2);
        let mut open_group = None;
        for part in &self.parts {
            if part.kind == Kind::Extra || kinds.contains(&part.kind) {
                continue;
            }
            match (part.group, argv.last_mut()) {
                (Some(_), Some(last)) if part.group == open_group => last.push_str(&part.text),
                (Some(_), _) => argv.push(format!("-{}", part.text)),
                (None, _) => argv.push(part.text.clone()),
            }
            open_group = part.group;
            argv.extend(part.value.clone());
        }
        argv
    }

    fn has(&self, kind: Kind) -> bool {
        self.parts.iter().any(|p| p.kind == kind)
    }

    fn drop_kinds(&mut self, kinds: &[Kind]) {
        self.parts.retain(|p| !kinds.contains(&p.kind));
    }

    /// Drop the flags of `skim FILE`. Returns the note for a budget flag.
    fn drop_view_flags(&mut self) -> Option<&'static str> {
        let budget = self.has(Kind::ViewFlag { budget: true });
        self.parts
            .retain(|p| !matches!(p.kind, Kind::ViewFlag { .. }));
        budget.then_some("--limit N lists fewer files")
    }

    fn shape(&self) -> Option<QueryShape> {
        let explicit =
            self.has(Kind::Switch(SwitchFlag::Fixed)) || self.has(Kind::Switch(SwitchFlag::Regex));
        let rule = WordRule::for_flags(
            self.has(Kind::Switch(SwitchFlag::IgnoreCase))
                || self.has(Kind::Switch(SwitchFlag::SmartCase)),
            self.has(Kind::Switch(SwitchFlag::Word)),
            self.has(Kind::Switch(SwitchFlag::Def)),
        );
        let pattern = self.parts.iter().find(|p| p.kind == Kind::Pattern)?;
        query_shape(&pattern.text, explicit, rule).ok()
    }

    /// Add the budget before the pattern or its end-of-flags marker.
    fn add_def_word_budget(&mut self) {
        if !self.has(Kind::Switch(SwitchFlag::Def))
            || self.has(TOKENS)
            || self.has(FILES)
            || self.has(COUNT)
            || !matches!(self.shape(), Some(QueryShape::Words(_)))
        {
            return;
        }
        if let Some(at) = self
            .parts
            .iter()
            .position(|p| matches!(p.kind, Kind::End | Kind::Pattern))
        {
            self.parts.insert(
                at,
                Part {
                    kind: TOKENS,
                    text: "--tokens".to_owned(),
                    value: Some(DEFAULT_DEF_TOKENS.to_string()),
                    group: None,
                },
            );
        }
    }

    /// Make `-l` or `-c` fit the query. For a list of words, drop `-c`, and
    /// drop `-l` with `--def`: the word view ranks the files that hold the
    /// words. In all other cases, drop the flags that only change how lines
    /// print. The outer `None`
    /// means the list flag is not the only problem with a budget query, or
    /// skim cannot choose between `-l` and `-c`.
    fn fix_list_flags(&mut self) -> Option<Option<&'static str>> {
        match (self.has(FILES), self.has(COUNT)) {
            (true, true) => return None,
            (false, false) => return Some(None),
            _ => {}
        }
        let words = matches!(self.shape()?, QueryShape::Words(_));
        if words && (self.has(COUNT) || self.has(Kind::Switch(SwitchFlag::Def))) {
            self.drop_kinds(&[FILES, COUNT]);
            return Some(Some(
                "without -l and -c, the word view ranks the files that hold the words",
            ));
        }
        if self.has(TOKENS) {
            // Do not hide a bad value or another conflict by removing the budget.
            parsed_query(&self.argv_without(&[FILES, COUNT]))?;
            self.drop_kinds(&[TOKENS]);
            return Some(None);
        }
        self.drop_kinds(&[
            Kind::Switch(SwitchFlag::All),
            Kind::Switch(SwitchFlag::Full),
            Kind::Value(ValueFlag::Context),
        ]);
        Some(None)
    }

    /// Turn the extra positional arguments into `-g` or `--root` flags.
    ///
    /// `None` when one of them is not a file or folder on disk (it can be a
    /// word of the pattern), or when no flag selects the same files.
    fn place_paths(&mut self, cwd: &Path, rules: &RootRules) -> Option<()> {
        let Some(slot) = self.parts.iter().position(|p| p.kind == Kind::Extra) else {
            return Some(());
        };
        // `skim search search NAME`: the message says to drop the word.
        if self
            .parts
            .iter()
            .any(|p| p.kind == Kind::Pattern && p.text == "search")
        {
            return None;
        }
        let flags = parsed_query(&self.argv())?;
        let targets = self
            .parts
            .iter()
            .filter(|p| p.kind == Kind::Extra)
            .map(|p| Target::on_disk(&p.text, cwd))
            .collect::<Option<Vec<_>>>()?;
        let scope = Scope {
            flags: &flags,
            cwd,
            rules,
        };
        let selected = scope
            .globs_for(&targets)
            .or_else(|| scope.root_for(&targets))?;

        // Of several -g values that fit a file, the last one wins. The new
        // ones go first, so a `-g '!NAME'` of the user still leaves files out.
        let at = self
            .parts
            .iter()
            .position(|p| matches!(p.kind, Kind::End | Kind::Value(ValueFlag::Glob)))
            .map_or(slot, |first| first.min(slot));
        self.parts.splice(at..at, selected);
        self.drop_kinds(&[Kind::Extra]);
        Some(())
    }
}

/// A `--name` argument, with `next` as its value when the flag takes one.
fn read_long(arg: &str, next: Option<&String>) -> Option<Part> {
    let (flag, attached) = match arg.split_once('=') {
        Some((flag, _)) => (flag, true),
        None => (arg, false),
    };
    let name = &flag[2..];
    if let Some(switch) = SwitchFlag::from_long(name) {
        return Some(Part::whole(Kind::Switch(switch), arg, None));
    }
    if let Some(value) = ValueFlag::from_long(name) {
        let next = next.filter(|_| !attached);
        return Some(Part::whole(Kind::Value(value), arg, next));
    }
    let (_, takes) = VIEW_FLAGS.iter().find(|(known, _)| *known == flag)?;
    let kind = Kind::ViewFlag {
        budget: *takes == ViewValue::Number,
    };
    let value = match next {
        Some(next) if !attached && *takes != ViewValue::None && !next.starts_with('-') => {
            // A word here can be the pattern. Do not guess.
            if !takes.accepts(next) {
                return None;
            }
            Some(next)
        }
        _ => None,
    };
    Some(Part::whole(kind, arg, value))
}

/// The letters of a short group such as `-iwF` or `-C3`. Returns how many
/// arguments the group used.
fn read_group(
    letters: &str,
    next: Option<&String>,
    index: usize,
    parts: &mut Vec<Part>,
) -> Option<usize> {
    for (at, letter) in letters.char_indices() {
        if let Some(switch) = SwitchFlag::from_short(letter) {
            parts.push(Part {
                kind: Kind::Switch(switch),
                text: letter.to_string(),
                value: None,
                group: Some(index),
            });
            continue;
        }
        let kind = Kind::Value(ValueFlag::from_short(letter)?);
        let attached = at + letter.len_utf8() < letters.len();
        parts.push(Part {
            kind,
            text: letters[at..].to_owned(),
            value: next.filter(|_| !attached).cloned(),
            group: Some(index),
        });
        return Some(if attached { 1 } else { 2 });
    }
    Some(1)
}

// ============================================================================
// Paths to filters
// ============================================================================

/// A path argument that is on disk.
struct Target {
    typed: String,
    canonical: PathBuf,
    is_dir: bool,
}

impl Target {
    /// `None` when `typed` is not a regular file or a folder.
    fn on_disk(typed: &str, cwd: &Path) -> Option<Self> {
        if typed.is_empty() {
            return None;
        }
        let canonical = cwd.join(typed).canonicalize().ok()?;
        let is_dir = canonical.is_dir();
        (is_dir || canonical.is_file()).then(|| Target {
            typed: typed.to_owned(),
            canonical,
            is_dir,
        })
    }
}

/// The query without its path arguments, and where it runs.
struct Scope<'a> {
    flags: &'a QueryFlags,
    cwd: &'a Path,
    rules: &'a RootRules,
}

impl Scope<'_> {
    /// One `-g` for each target, relative to the root of the query. An empty
    /// list when a target is the root itself, because the root holds the others.
    ///
    /// `None` when a target is outside the root, or when the user already gives a `-g` that keeps files: two such
    /// globs keep the files of both, so the search would grow.
    fn globs_for(&self, targets: &[Target]) -> Option<Vec<Part>> {
        let explicit = self.flags.root.as_deref();
        let root = resolve_scan_root(explicit, self.cwd, self.rules, &SEARCH_ROOT_WORDS)
            .ok()?
            .path;
        let below_root = targets
            .iter()
            .map(|target| Some((target.canonical.strip_prefix(&root).ok()?, target.is_dir)))
            .collect::<Option<Vec<_>>>()?;
        if below_root.iter().any(|(rel, _)| rel.as_os_str().is_empty()) {
            return Some(Vec::new());
        }
        below_root
            .into_iter()
            .map(|(rel, is_dir)| Some(glob_part(&self.checked_glob(&root, rel, is_dir)?)))
            .collect()
    }

    /// `--root` for one target: the folder itself, or the folder that holds
    /// the file, with a `-g` for the file.
    ///
    /// `None` when the user gives `--root`, or a `-g` with a `/`: such a glob
    /// is relative to the root, so a new root changes what it keeps.
    fn root_for(&self, targets: &[Target]) -> Option<Vec<Part>> {
        let [target] = targets else {
            return None;
        };
        if self.flags.root.is_some() || self.flags.globs.iter().any(|glob| glob.contains('/')) {
            return None;
        }
        if target.is_dir {
            target.canonical.parent()?;
            first_listed(&target.canonical, Path::new(""), self.rules)?;
            return Some(vec![root_part(&target.typed)]);
        }
        let folder = target.canonical.parent()?;
        // `skim search` lists the whole root before it applies -g. Do not send
        // the user to a scan of `/` or of a home folder for one file.
        let is_broad = folder.parent().is_none()
            || self
                .rules
                .home
                .as_deref()
                .is_some_and(|home| home.starts_with(folder));
        if is_broad {
            return None;
        }
        let glob = self.checked_glob(folder, Path::new(target.canonical.file_name()?), false)?;
        Some(vec![root_part(folder.to_str()?), glob_part(&glob)])
    }

    /// The glob for `rel` below `root`, after a check that the search lists a
    /// file there and that the filters keep it.
    fn checked_glob(&self, root: &Path, rel: &Path, is_dir: bool) -> Option<String> {
        if self.flags.globs.iter().any(|glob| !glob.starts_with('!')) {
            return None;
        }
        let glob = path_glob(rel.to_str()?, is_dir);
        let found = first_listed(root, rel, self.rules)?;
        let keeps = |globs: &[String], types: &[String]| {
            PathFilter::new(root, globs, types).is_ok_and(|filter| filter.keeps(&found))
        };
        if !keeps(std::slice::from_ref(&glob), &[]) {
            return None;
        }
        // A folder can hold other files that the filters of the user keep. A
        // file that they leave out gives a search with no file.
        if !is_dir {
            let mut globs = vec![glob.clone()];
            globs.extend(self.flags.globs.iter().cloned());
            if !keeps(&globs, &self.flags.types) {
                return None;
            }
        }
        Some(glob)
    }
}

fn glob_part(glob: &str) -> Part {
    Part::whole(Kind::Value(ValueFlag::Glob), "-g", Some(&glob.to_owned()))
}

fn root_part(dir: &str) -> Part {
    Part::whole(
        Kind::Value(ValueFlag::Root),
        "--root",
        Some(&dir.to_owned()),
    )
}

/// The glob that fits exactly the root-relative path `rel`, or every file
/// below it for a folder.
///
/// A glob with no `/` fits a name in any folder, and a leading `!`, `#` or `-`
/// has its own meaning, so these paths start with `/`.
fn path_glob(rel: &str, is_dir: bool) -> String {
    let mut glob = String::with_capacity(rel.len() + 4);
    if (!is_dir && !rel.contains('/')) || rel.starts_with(['!', '#', '-']) {
        glob.push('/');
    }
    for c in rel.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '{' | '}' | '\\') {
            glob.push('\\');
        }
        glob.push(c);
    }
    if is_dir {
        glob.push_str("/**");
    }
    glob
}

#[cfg(test)]
#[path = "suggest_tests.rs"]
mod tests;
