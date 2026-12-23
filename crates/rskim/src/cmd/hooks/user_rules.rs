//! The user's own ask and deny rules, checked against the typed command.
//!
//! A host matches its rules against the command that it gets. A hook that
//! changes the command also changes the text that the host matches, so the hook
//! reads the rules first and checks them against the command as typed.
//!
//! The match may be wider than the match of the host, never narrower. A match
//! that is too wide leaves a command as typed, and the host then decides. A
//! rules file that cannot be read or understood counts as a match for the same
//! reason.

use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::cmd::safe_fs::{ReadFailure, read_regular_bounded};

/// The most bytes read from one rules file.
const MAX_RULES_FILE_BYTES: u64 = 1024 * 1024;
/// The most command rules kept over all files.
const MAX_RULES: usize = 4096;
/// The most segments of one command that are checked.
const MAX_SEGMENTS: usize = 64;
/// The most words of one command that are checked.
const MAX_WORDS: usize = 1024;

/// What the user's rules say about a typed command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// No rule matches.
    Clear,
    /// An ask rule matches, a rule matches only in the wide sense, or the
    /// answer is not known.
    Ask,
    /// A deny rule matches as the host documents it.
    Deny,
}

/// The ask and deny rules of one host for shell commands.
#[derive(Debug, Default)]
pub(crate) struct UserRules {
    deny: Vec<String>,
    ask: Vec<String>,
    unknown: Option<PathBuf>,
}

impl UserRules {
    /// Add the `permissions.deny` and `permissions.ask` rules of a JSON
    /// settings file that apply to the shell tool `tool`.
    ///
    /// An absent file has no rules.
    pub(crate) fn add_settings_file(&mut self, path: &Path, tool: &str) {
        let Ok(text) = read_rules_file(path) else {
            return self.mark_unknown(path);
        };
        let Some(text) = text else { return };
        let added = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|settings| self.add_settings(&settings, tool));
        if added.is_none() {
            self.mark_unknown(path);
        }
    }

    /// `None` when the settings do not have the documented shape.
    fn add_settings(&mut self, settings: &Value, tool: &str) -> Option<()> {
        let Some(permissions) = settings.as_object()?.get("permissions") else {
            return Some(());
        };
        let permissions = permissions.as_object()?;
        for (key, rules) in [("deny", &mut self.deny), ("ask", &mut self.ask)] {
            let Some(entries) = permissions.get(key) else {
                continue;
            };
            for entry in entries.as_array()? {
                rules.extend(command_pattern(entry.as_str()?, tool)?);
                if rules.len() > MAX_RULES {
                    return None;
                }
            }
        }
        Some(())
    }

    /// Record that the rules at `path` are not known. Every verdict is then at
    /// least [`Verdict::Ask`].
    pub(crate) fn mark_unknown(&mut self, path: &Path) {
        self.unknown.get_or_insert_with(|| path.to_path_buf());
    }

    /// The first rules file or folder that could not be read or understood.
    pub(crate) fn unknown(&self) -> Option<&Path> {
        self.unknown.as_deref()
    }

    /// Check every segment of the typed command.
    pub(crate) fn verdict(&self, command: &str) -> Verdict {
        if self.deny.is_empty() && self.ask.is_empty() && self.unknown.is_none() {
            return Verdict::Clear;
        }
        let Some(segments) = split_words(command) else {
            return Verdict::Ask;
        };
        let texts: Vec<String> = segments
            .iter()
            .flat_map(|words| {
                let command = &words[assignments(words)..];
                [join(command, |w| &w.plain), join(command, |w| &w.raw)]
            })
            .collect();
        let any = |rules: &[String], matches: fn(&str, &str) -> bool| {
            rules
                .iter()
                .any(|rule| texts.iter().any(|text| matches(rule, text)))
        };
        if any(&self.deny, matches_strictly) {
            Verdict::Deny
        } else if self.unknown.is_some()
            || any(&self.deny, matches_widely)
            || any(&self.ask, matches_widely)
        {
            Verdict::Ask
        } else {
            Verdict::Clear
        }
    }
}

/// The text of a rules file, `None` when there is no file.
///
/// The host follows a link to a settings file, so a link is resolved first. A
/// link without a target is an error and not an absent file.
fn read_rules_file(path: &Path) -> Result<Option<String>, ReadFailure> {
    use std::io::ErrorKind::{NotADirectory, NotFound};

    match std::fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(e) if matches!(e.kind(), NotFound | NotADirectory) => return Ok(None),
        Err(e) => return Err(ReadFailure::Inspect(e)),
    }
    let target = path.canonicalize().map_err(ReadFailure::Open)?;
    let (text, _) = read_regular_bounded(&target, MAX_RULES_FILE_BYTES)?.into_text()?;
    Ok(Some(text))
}

// ============================================================================
// Rule text
// ============================================================================

/// The command pattern of `rule`: `Some(None)` when the rule is not for `tool`,
/// `None` when the rule has no end.
///
/// `Tool` and `Tool(*)` give `*`. A `:*` at the end is the same as ` *`; at any
/// other place it is literal text. A glob in the tool name counts only without a
/// specifier.
fn command_pattern(rule: &str, tool: &str) -> Option<Option<String>> {
    let rule = rule.trim();
    let Some((name, rest)) = rule.split_once('(') else {
        return Some(glob(rule, tool).then(|| "*".to_string()));
    };
    if name.trim() != tool {
        return Some(None);
    }
    let text = rest.strip_suffix(')')?;
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    Some(Some(match text.strip_suffix(":*") {
        Some(prefix) if !prefix.is_empty() => format!("{prefix} *"),
        Some(_) => "*".to_string(),
        None if text.is_empty() => "*".to_string(),
        None => text,
    }))
}

/// Whether `rule` matches `text` as the host documents it: `*` stands for any
/// text, and a single ` *` at the end also matches the bare command.
fn matches_strictly(rule: &str, text: &str) -> bool {
    glob(rule, text)
        || rule
            .strip_suffix(" *")
            .is_some_and(|bare| !bare.contains('*') && bare == text)
}

/// Whether `rule` matches the start of `text` up to a word end.
fn matches_widely(rule: &str, text: &str) -> bool {
    let bare = rule.strip_suffix(" *").unwrap_or(rule);
    glob(rule, text) || glob(bare, text) || glob(&format!("{bare} *"), text)
}

/// Whether `pattern` matches all of `text`; `*` stands for any text.
fn glob(pattern: &str, text: &str) -> bool {
    let Some((head, rest)) = pattern.split_once('*') else {
        return pattern == text;
    };
    let Some(mut text) = text.strip_prefix(head) else {
        return false;
    };
    let mut pieces = rest.split('*');
    let tail = pieces.next_back().unwrap_or_default();
    for piece in pieces {
        let Some(at) = text.find(piece) else {
            return false;
        };
        text = &text[at + piece.len()..];
    }
    text.ends_with(tail)
}

// ============================================================================
// Command words
// ============================================================================

/// One word of a command, as typed and as the program gets it.
#[derive(Debug, Default, PartialEq, Eq)]
struct Word {
    raw: String,
    plain: String,
}

fn join(words: &[Word], text: fn(&Word) -> &String) -> String {
    let words: Vec<&str> = words.iter().map(|word| text(word).as_str()).collect();
    words.join(" ")
}

/// The number of `NAME=value` words at the start of a segment.
fn assignments(words: &[Word]) -> usize {
    words
        .iter()
        .take_while(|word| {
            word.raw.split_once('=').is_some_and(|(name, _)| {
                name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
                    && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            })
        })
        .count()
}

/// Split a command into segments of words.
///
/// The host splits at `&&`, `||`, `;`, `|`, `|&`, `&` and newlines and drops
/// quotes, redirects and comments, so this does too. Returns `None` for a quote
/// without an end and above the bounds.
fn split_words(command: &str) -> Option<Vec<Vec<Word>>> {
    let mut segments = vec![Vec::new()];
    let mut word: Option<Word> = None;
    let mut is_redirect_target = false;
    let mut word_count = 0;
    let mut chars = command.chars().peekable();
    while let Some(c) = chars.next() {
        let is_end = c.is_whitespace() || matches!(c, ';' | '|' | '&' | '(' | ')' | '<' | '>');
        if !is_end {
            if c == '#' && word.is_none() {
                while chars.next_if(|c| *c != '\n').is_some() {}
                continue;
            }
            let word = word.get_or_insert_default();
            word.raw.push(c);
            match c {
                '\\' => {
                    let escaped = chars.next()?;
                    word.raw.push(escaped);
                    word.plain.push(escaped);
                }
                '\'' | '"' => push_quoted(word, c, &mut chars)?,
                _ => word.plain.push(c),
            }
            continue;
        }
        let is_redirect = matches!(c, '<' | '>') || (c == '&' && chars.peek() == Some(&'>'));
        if let Some(word) = word.take() {
            let is_descriptor = is_redirect && word.raw.bytes().all(|b| b.is_ascii_digit());
            if !is_descriptor && !std::mem::take(&mut is_redirect_target) {
                word_count += 1;
                segments.last_mut()?.push(word);
            }
        }
        if is_redirect {
            while chars
                .next_if(|c| matches!(c, '<' | '>' | '&' | '|'))
                .is_some()
            {}
            is_redirect_target = true;
        } else if c == '\n' || !c.is_whitespace() {
            is_redirect_target = false;
            segments.push(Vec::new());
        }
        if word_count > MAX_WORDS || segments.len() > 2 * MAX_SEGMENTS {
            return None;
        }
    }
    if let Some(word) = word.filter(|_| !is_redirect_target) {
        segments.last_mut()?.push(word);
    }
    segments.retain(|words| !words.is_empty());
    (segments.len() <= MAX_SEGMENTS).then_some(segments)
}

/// Add the text up to the closing `quote` to `word`.
fn push_quoted(
    word: &mut Word,
    quote: char,
    chars: &mut std::iter::Peekable<std::str::Chars>,
) -> Option<()> {
    loop {
        let c = chars.next()?;
        word.raw.push(c);
        if c == quote {
            return Some(());
        }
        if c == '\\' && quote == '"' {
            let escaped = chars.next()?;
            word.raw.push(escaped);
            if !matches!(escaped, '"' | '\\' | '$' | '`') {
                word.plain.push(c);
            }
            word.plain.push(escaped);
        } else {
            word.plain.push(c);
        }
    }
}

#[cfg(test)]
#[path = "user_rules_tests.rs"]
mod tests;
