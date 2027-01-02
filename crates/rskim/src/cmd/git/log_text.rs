//! The text that git prints for a plain `git log`, from the run of the short view.
//!
//! The short view uses a `--format` of skim, so its output is not the output of
//! the command that the user typed. `skim stats` needs the typed one, and the
//! view must count what it leaves out. A second `git log` could walk the whole
//! history again. So the format of skim also carries hidden parts, between NULs,
//! and [`LogReader`] takes them out of the stream before the capture limit
//! counts them.

use std::io::{self, Read};
use std::sync::{Arc, Mutex, PoisonError};

use crate::runner::CommandRunner;

/// The most text that skim keeps for the count. More would delay the end of the
/// command, because the count reads all of it.
const COUNT_LIMIT: usize = 1024 * 1024;

/// `view` with three hidden parts for each commit: the first two columns of the
/// body, the first two columns of the notes, and the parts of git's default
/// text.
///
/// The first two parts only say whether there is a body or a note, and two
/// columns are the least that git can give. With `notes` off the second part
/// stays empty: git does not expand `%N` under `--no-notes`.
pub(super) fn with_hidden_parts(view: &str, short_hash: bool, notes: bool) -> String {
    let hash = if short_hash { "%h" } else { "%H" };
    let notes = if notes { "%<(2,trunc)%N" } else { "" };
    format!("{view}%x00%<(2,trunc)%b%x00{notes}%x00{hash}%n%p%n%aN <%aE>%n%ad%n%B%x00")
}

/// What [`LogReader`] took out of the stream.
#[derive(Debug, Default)]
pub(super) struct HiddenText {
    pub(super) commits: usize,
    /// The commits that have a body.
    pub(super) bodies: usize,
    /// The commits that have notes.
    pub(super) notes: usize,
    /// The commits with more than one parent.
    pub(super) merges: usize,
    /// Git's default text of the commits up to the limit.
    typed: String,
    /// The end of the view of these commits, if the limit left some out.
    rest_from: Option<usize>,
}

impl HiddenText {
    /// The output of the command that the user typed, or `None` if the format had
    /// no hidden parts.
    ///
    /// `view` stands in for the commits past the limit. It is shorter than git's
    /// text, so the count is then too low and never too high.
    pub(super) fn typed_text(self, view: &str) -> Option<String> {
        if self.typed.is_empty() {
            return None;
        }
        let rest = self.rest_from.and_then(|at| view.get(at..));
        Some(self.typed + rest.unwrap_or_default())
    }
}

/// The part of the stream that the next byte belongs to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    View,
    Body,
    Notes,
    Typed,
}

/// Gives the text of the view and keeps the hidden parts in a [`HiddenText`].
///
/// A commit message has no NUL, so each NUL ends a part. All other text stays as
/// git wrote it, also a line that git adds between two commits
/// (`log.showSignature`).
pub(super) struct LogReader<R> {
    inner: R,
    part: Part,
    field: Vec<u8>,
    shown: usize,
    /// The end of the view of the last commit in the typed text.
    covered: usize,
    limit: usize,
    hidden: Arc<Mutex<HiddenText>>,
}

impl<R: Read> LogReader<R> {
    pub(super) fn new(inner: R, hidden: Arc<Mutex<HiddenText>>) -> Self {
        Self::with_limit(inner, hidden, COUNT_LIMIT)
    }

    fn with_limit(inner: R, hidden: Arc<Mutex<HiddenText>>, limit: usize) -> Self {
        Self {
            inner,
            part: Part::View,
            field: Vec::new(),
            shown: 0,
            covered: 0,
            limit,
            hidden,
        }
    }

    /// Move the bytes of the view to the front of `chunk` and return their number.
    fn keep_view(&mut self, chunk: &mut [u8]) -> usize {
        let mut kept = 0;
        for at in 0..chunk.len() {
            let byte = chunk[at];
            if byte == 0 {
                self.end_part();
            } else if self.part == Part::View {
                chunk[kept] = byte;
                kept += 1;
                self.shown += 1;
            } else if self.field.len() <= self.limit {
                self.field.push(byte);
            }
        }
        kept
    }

    fn end_part(&mut self) {
        let mut hidden = self.hidden.lock().unwrap_or_else(PoisonError::into_inner);
        self.part = match self.part {
            Part::View => Part::Body,
            Part::Body => {
                hidden.commits += 1;
                hidden.bodies += usize::from(!self.field.trim_ascii().is_empty());
                Part::Notes
            }
            Part::Notes => {
                hidden.notes += usize::from(!self.field.trim_ascii().is_empty());
                Part::Typed
            }
            Part::Typed => {
                // The second line holds the parents.
                let parents = self.field.split(|&byte| byte == b'\n').nth(1);
                hidden.merges += usize::from(parents.is_some_and(|line| line.contains(&b' ')));
                if hidden.rest_from.is_none() {
                    let commit = default_text(&String::from_utf8_lossy(&self.field));
                    if hidden.typed.len() + commit.len() < self.limit {
                        if !hidden.typed.is_empty() {
                            hidden.typed.push('\n');
                        }
                        hidden.typed.push_str(&commit);
                        self.covered = self.shown;
                    } else {
                        hidden.rest_from = Some(self.covered);
                    }
                }
                Part::View
            }
        };
        self.field.clear();
    }
}

impl<R: Read> Read for LogReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        // A chunk without view text is not the end of the stream.
        loop {
            let read = self.inner.read(buf)?;
            if read == 0 {
                return Ok(0);
            }
            let kept = self.keep_view(&mut buf[..read]);
            if kept > 0 {
                return Ok(kept);
            }
        }
    }
}

/// One commit as git's default format prints it, from the parts of
/// [`with_hidden_parts`].
fn default_text(parts: &str) -> String {
    let mut lines = parts.splitn(5, '\n');
    let mut next = || lines.next().unwrap_or_default();
    let (hash, parents, author, date, message) = (next(), next(), next(), next(), next());
    let merge = if parents.contains(' ') {
        format!("Merge: {parents}\n")
    } else {
        String::new()
    };
    let mut text = format!("commit {hash}\n{merge}Author: {author}\nDate:   {date}\n\n");
    for line in message.trim_end().lines() {
        text.push_str("    ");
        text.push_str(line.trim_end());
        text.push('\n');
    }
    text
}

/// Whether the git config gives `git log` another default text. A config that
/// skim cannot read counts.
pub(super) fn config_changes_default_text(global_flags: &[String]) -> bool {
    /// The code of `git config` for "no such key".
    const NOT_SET: i32 = 1;
    let mut args: Vec<&str> = global_flags.iter().map(String::as_str).collect();
    args.extend([
        "config",
        "--get-regexp",
        r"^(format\.pretty|log\.abbrevcommit)$",
    ]);
    // `GIT_CONFIG` changes `git config`, not `git log`.
    CommandRunner::new()
        .run_without_env("git", &args, "GIT_CONFIG")
        .map_or(true, |output| output.exit_code != Some(NOT_SET))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Gives at most `step` bytes for each read.
    struct Slow<'a> {
        bytes: &'a [u8],
        step: usize,
    }

    impl Read for Slow<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let len = self.step.min(buf.len());
            self.bytes.read(&mut buf[..len])
        }
    }

    fn split(stream: &str, step: usize, limit: usize) -> (String, HiddenText) {
        let hidden = Arc::new(Mutex::new(HiddenText::default()));
        let bytes = stream.as_bytes();
        let mut view = String::new();
        LogReader::with_limit(Slow { bytes, step }, Arc::clone(&hidden), limit)
            .read_to_string(&mut view)
            .unwrap();
        let hidden = std::mem::take(&mut *hidden.lock().unwrap());
        (view, hidden)
    }

    const TWO_COMMITS: &str = "a1 cut (1 day ago) <T>\0..\n\n\0..\n\n\0a1a1\np1\nT <t@x>\nMon\ncut\n\nbody  \n\0\n\
                               Good signature\r\n\
                               b2 merge (1 day ago) <T>\0  \0  \0b2b2\np1 p2\nT <t@x>\nTue\nmerge\n\0\n";

    #[test]
    fn hidden_parts_leave_the_view_and_give_the_default_text() {
        for step in [1, 7, 8192] {
            let (view, hidden) = split(TWO_COMMITS, step, 1000);
            assert_eq!(
                view,
                "a1 cut (1 day ago) <T>\nGood signature\r\nb2 merge (1 day ago) <T>\n"
            );
            assert_eq!((hidden.commits, hidden.bodies), (2, 1));
            assert_eq!((hidden.notes, hidden.merges), (1, 1));
            assert_eq!(
                hidden.typed_text(&view).unwrap(),
                "commit a1a1\nAuthor: T <t@x>\nDate:   Mon\n\n    cut\n    \n    body\n\n\
                 commit b2b2\nMerge: p1 p2\nAuthor: T <t@x>\nDate:   Tue\n\n    merge\n"
            );
        }
    }

    #[test]
    fn the_view_stands_in_for_commits_past_the_limit() {
        let (view, hidden) = split(TWO_COMMITS, 8192, 100);
        assert_eq!(hidden.commits, 2);
        assert_eq!(
            hidden.typed_text(&view).unwrap(),
            "commit a1a1\nAuthor: T <t@x>\nDate:   Mon\n\n    cut\n    \n    body\n\
             \nGood signature\r\nb2 merge (1 day ago) <T>\n"
        );
    }

    #[test]
    fn text_without_hidden_parts_stays_as_it_is() {
        let text = "a1 subject\r\nno newline at the end";
        let (view, hidden) = split(text, 8192, 1000);
        assert_eq!(view, text);
        assert_eq!((hidden.commits, hidden.bodies), (0, 0));
        assert!(hidden.typed_text(&view).is_none());
    }
}
