//! Deny rules for file paths, checked against the files that a command names.
//!
//! Claude Code applies a deny `Read(path)` rule to the shell commands that it
//! knows as file commands. [`PATH_COMMANDS`] lists the ones that skim changes.
//! A match leaves the command as typed, so the host decides.
//!
//! A rule path is matched at any depth and without case. That is wider than the
//! host, never narrower.

use std::cell::OnceCell;
use std::path::{Component, Path, PathBuf};

use ignore::gitignore::{Gitignore, GitignoreBuilder};

use super::user_rules::{Word, assignments};

/// The commands that skim changes and that Claude Code checks against path
/// rules. The test `every_changed_command_has_a_path_decision` fails when the
/// rule table gets a command that is not in this list or in the list of the
/// commands without a check.
pub(crate) const PATH_COMMANDS: &[&[&str]] = &[
    &["cat"],
    &["head"],
    &["tail"],
    &["grep"],
    &["rg"],
    &["wc"],
    &["ls"],
    &["find"],
    &["git", "diff"],
];

/// The most path rules kept over all files.
const MAX_PATH_RULES: usize = 1024;
/// The most words of one file command that are checked.
const MAX_FILE_WORDS: usize = 64;

/// The folders that a rule path or a command word starts from.
#[derive(Debug, Default)]
pub(super) struct PathFolders {
    /// The folder of the command.
    pub(super) cwd: Option<PathBuf>,
    pub(super) home: Option<PathBuf>,
    /// The folders that a `/path` rule can start from.
    pub(super) sources: Vec<PathBuf>,
}

/// The deny rules for file paths.
#[derive(Debug, Default)]
pub(super) struct PathRules {
    deny: Vec<String>,
    pub(super) folders: PathFolders,
}

impl PathRules {
    pub(super) fn is_empty(&self) -> bool {
        self.deny.is_empty()
    }

    /// Keep `rule` when it is a `Read(path)` rule. `None` when the rule has no
    /// end or there are too many rules.
    ///
    /// `Read` and `Read(*)` stop no shell command. A `!` rule only takes paths
    /// out of other rules; without it the match is wider.
    pub(super) fn add_deny(&mut self, rule: &str) -> Option<()> {
        let Some(("Read", rest)) = rule.trim().split_once('(') else {
            return Some(());
        };
        let path = rest.strip_suffix(')')?.trim();
        if !matches!(path, "" | "*") && !path.starts_with('!') {
            self.deny.push(path.to_string());
        }
        (self.deny.len() <= MAX_PATH_RULES).then_some(())
    }

    /// Whether a file command in `segments` can name a denied path. `true` also
    /// when the path is not known before the shell runs.
    pub(super) fn may_match(&self, segments: &[Vec<Word>]) -> bool {
        if self.deny.is_empty() {
            return false;
        }
        // The folder after each `cd`. All of them count, because a `cd` can fail.
        let mut folders: Vec<PathBuf> = self.folders.cwd.iter().cloned().collect();
        let mut is_folder_known = !folders.is_empty();
        let matcher = OnceCell::new();
        segments.iter().any(|words| {
            let words = &words[assignments(words)..];
            let Some(files) = file_words(words) else {
                match words {
                    [name, folder] if name.plain == "cd" && self.is_literal_folder(folder) => {
                        let next = folders
                            .last()
                            .map(|last| self.resolve(last, folder, &folder.plain));
                        folders.extend(next);
                    }
                    // Also behind another word, as in `command cd src`.
                    _ => {
                        is_folder_known &= !words
                            .iter()
                            .any(|word| matches!(word.plain.as_str(), "cd" | "pushd" | "popd"));
                    }
                }
                return false;
            };
            if !is_folder_known
                || files.len() > MAX_FILE_WORDS
                || files.iter().any(|word| self.needs_shell(word))
            {
                return true;
            }
            let Some(matcher) = matcher.get_or_init(|| self.matcher()) else {
                return true;
            };
            folders.iter().any(|folder| {
                is_match(matcher, folder)
                    || files.iter().any(|word| {
                        path_texts(word)
                            .any(|text| is_match(matcher, &self.resolve(folder, word, text)))
                    })
            })
        })
    }

    /// Whether only the shell knows the path in `word`.
    fn needs_shell(&self, word: &Word) -> bool {
        word.needs_shell || (word.is_from_home && self.folders.home.is_none())
    }

    fn is_literal_folder(&self, word: &Word) -> bool {
        !self.needs_shell(word) && word.glob_at.is_none() && !word.plain.starts_with('-')
    }

    /// The path that `text`, a part of `word`, names from `folder`.
    fn resolve(&self, folder: &Path, word: &Word, text: &str) -> PathBuf {
        let home = self.folders.home.as_ref().filter(|_| word.is_from_home);
        match home.zip(text.strip_prefix('~')) {
            Some((home, rest)) => home.join(rest.trim_start_matches('/')),
            None => folder.join(text),
        }
    }

    /// `None` when a rule path is not usable as a gitignore pattern.
    fn matcher(&self) -> Option<Gitignore> {
        let mut builder = GitignoreBuilder::new("");
        builder.case_insensitive(true).ok()?;
        for rule in &self.deny {
            builder.add_line(None, &pattern(rule)).ok()?;
            for real in self.real_rules(rule) {
                builder.add_line(None, &pattern(&real)).ok()?;
            }
        }
        builder.build().ok()
    }

    /// `rule` with its folder resolved, for each folder that it goes through a
    /// link in.
    fn real_rules(&self, rule: &str) -> Vec<String> {
        let (folders, rest) = if let Some(rest) = rule.strip_prefix("//") {
            (vec![Path::new("/")], rest)
        } else if let Some(rest) = rule.strip_prefix("~/") {
            (
                self.folders.home.iter().map(PathBuf::as_path).collect(),
                rest,
            )
        } else if let Some(rest) = rule.strip_prefix('/') {
            let sources = self.folders.sources.iter().map(PathBuf::as_path);
            (sources.collect(), rest)
        } else {
            return Vec::new();
        };
        let (folder, name) = split_at_glob(rest, rest.find(['*', '?', '[', '\\']));
        folders
            .into_iter()
            .filter_map(|start| {
                let typed = start.join(folder);
                let real = real_path(&typed).filter(|real| *real != typed)?;
                let real = from_root(&real);
                Some(format!("{}/{name}", escape(real.to_str()?)))
            })
            .collect()
    }
}

/// The words of a file command that can name a path. `None` for any other
/// command.
fn file_words(words: &[Word]) -> Option<Vec<&Word>> {
    let command = PATH_COMMANDS.iter().find(|command| {
        words.len() >= command.len() && command.iter().zip(words).all(|(name, w)| *name == w.plain)
    })?;
    let words = &words[command.len()..];
    let pattern = match command {
        ["grep"] => search_pattern(words, "EFGHILPRTUZabchilnoqrsuvwxyz"),
        ["rg"] => search_pattern(words, "FHILNPSUabchilnopqsuvwxz"),
        _ => None,
    };
    let words = words.iter().enumerate();
    Some(
        words
            .filter(|(i, _)| Some(*i) != pattern)
            .map(|(_, w)| w)
            .collect(),
    )
}

/// The position of the search pattern, which is not a path: the first word
/// after flags that take no value. `None` when that is not certain, also when a
/// flag in any place gives the pattern and the first word is a file.
fn search_pattern(words: &[Word], flags_without_value: &str) -> Option<usize> {
    if words.iter().any(|word| may_give_pattern(&word.plain)) {
        return None;
    }
    let at = words.iter().position(|word| {
        !word.plain.strip_prefix('-').is_some_and(|flags| {
            !flags.is_empty() && flags.chars().all(|c| flags_without_value.contains(c))
        })
    })?;
    let word = &words[at];
    (!word.needs_shell && !word.plain.starts_with('-')).then_some(at)
}

/// Whether `word` can be a flag that gives the search pattern: `-e` or `-f`, also
/// in a group of short flags, or `--regexp` or `--file`, also cut short.
fn may_give_pattern(word: &str) -> bool {
    match word.strip_prefix("--") {
        Some(long) => {
            let name = long.split_once('=').map_or(long, |(name, _)| name);
            !name.is_empty() && ["regexp", "file"].iter().any(|flag| flag.starts_with(name))
        }
        None => word
            .strip_prefix('-')
            .is_some_and(|flags| flags.contains(['e', 'f'])),
    }
}

/// The texts of a word that can be a path: the word, and the value of a flag.
///
/// A glob gives many names. Only the literal folder in front of it counts.
fn path_texts(word: &Word) -> impl Iterator<Item = &str> {
    let (text, _) = split_at_glob(&word.plain, word.glob_at);
    let long = text
        .strip_prefix("--")
        .and_then(|flag| flag.split_once('='))
        .map(|(_, value)| value);
    let short = text
        .strip_prefix('-')
        .and_then(|flag| flag.get(1..))
        .filter(|_| !text.starts_with("--"));
    [Some(text), long, short]
        .into_iter()
        .flatten()
        .filter(|text| !text.is_empty())
}

/// Split `text` after the last folder in front of the glob at `glob_at`.
fn split_at_glob(text: &str, glob_at: Option<usize>) -> (&str, &str) {
    let end = glob_at.map_or(text.len(), |at| {
        text[..at].rfind('/').map_or(0, |slash| slash + 1)
    });
    text.split_at(end)
}

/// The gitignore pattern that matches the path of `rule` at any depth, and the
/// folder itself for a `folder/**` rule.
fn pattern(rule: &str) -> String {
    let mut path = rule;
    while let Some(rest) = ["./", "../", "~/", "/"]
        .iter()
        .find_map(|start| path.strip_prefix(start))
    {
        path = rest;
    }
    while let Some(rest) = path.strip_suffix("/**").or(path.strip_suffix('/')) {
        path = rest;
    }
    if matches!(path, "" | "." | ".." | "~") {
        return "**".to_string();
    }
    // The host reads a brace as text.
    format!("**/{}", path.replace('{', "\\{").replace('}', "\\}"))
}

fn escape(path: &str) -> String {
    let mut escaped = String::with_capacity(path.len());
    for c in path.chars() {
        if matches!(c, '*' | '?' | '[' | '\\') {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

/// Whether the path as written or the file that it leads to matches.
fn is_match(matcher: &Gitignore, path: &Path) -> bool {
    std::iter::once(path.to_path_buf())
        .chain(real_path(path))
        .any(|path| {
            matcher
                .matched_path_or_any_parents(from_root(&path), true)
                .is_ignore()
        })
}

/// `path` with its links resolved. For a file that does not exist, the folder is
/// resolved.
fn real_path(path: &Path) -> Option<PathBuf> {
    path.canonicalize()
        .or_else(|error| match (path.parent(), path.file_name()) {
            (Some(folder), Some(name)) => folder.canonicalize().map(|real| real.join(name)),
            _ => Err(error),
        })
        .ok()
}

/// The names of `path` below the root, with `.` and `..` resolved by name.
fn from_root(path: &Path) -> PathBuf {
    let mut names = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(name) => names.push(name),
            Component::ParentDir => {
                names.pop();
            }
            Component::Prefix(_) | Component::RootDir | Component::CurDir => {}
        }
    }
    names
}

#[cfg(test)]
#[path = "path_rules_tests.rs"]
mod tests;
