//! `git status`: a short view of git's own long output.
//!
//! The view is made from the text that the user typed. There is one only if each
//! line of that text has a known form. A repo with an operation that is not
//! finished, a detached HEAD, a conflict or a changed submodule prints lines of
//! other forms, so the reader then gets git's own text.

use std::process::ExitCode;

use crate::cmd::execution as exec;
use crate::cmd::{OutputFormat, extract_output_format};
use crate::output::canonical::GitResult;
use crate::output::fidelity::Completeness;
use crate::output::strip_ansi;
use crate::runner::CommandRunner;

/// Run `git status` with compression.
pub(super) fn run_status(
    global_flags: &[String],
    args: &[String],
    show_stats: bool,
    rec: crate::analytics::RecordingContext<'_>,
) -> anyhow::Result<ExitCode> {
    let (filtered_args, output_format) = extract_output_format(args);
    let mut full_args: Vec<String> = global_flags.to_vec();
    full_args.push("status".to_string());
    full_args.extend(filtered_args);

    let label = super::build_analytics_label("status", args, show_stats, rec.enabled);
    let arg_refs: Vec<&str> = full_args.iter().map(String::as_str).collect();
    let output = CommandRunner::new().run("git", &arg_refs)?;
    if output.exit_code != Some(0) {
        return super::forward_failure(output, label, show_stats, rec);
    }

    // The warnings come first: a harness can hide the end of a large output.
    if super::forward_stderr(&output.stderr)? == exec::StdoutStatus::PipeClosed {
        return Ok(exec::pipe_closed_exit());
    }

    let view = parse_status(&strip_ansi(&output.stdout));
    let (result_str, tier) = match output_format {
        OutputFormat::Json => {
            let (result, completeness) = match view {
                // The hints of git are not in the envelope.
                Some(result) => (result, Completeness::Lossy),
                None => (
                    super::every_line("status", &output.stdout),
                    Completeness::Reencoded,
                ),
            };
            let (json, status) = super::emit_git_json(&result, completeness)?;
            if status == exec::StdoutStatus::PipeClosed {
                return Ok(exec::pipe_closed_exit());
            }
            (json, "full")
        }
        OutputFormat::Text => {
            let view = view.map(|result| result.to_string()).filter(|view| {
                matches!(
                    exec::savings_decision(&output.stdout, view),
                    exec::SavingsDecision::Keep
                )
            });
            let (written, result_str, tier) = match view {
                Some(view) => (exec::write_line_to_stdout(&view)?, view, "full"),
                None => (
                    exec::write_to_stdout(&output.stdout)?,
                    output.stdout.clone(),
                    "passthrough",
                ),
            };
            if written == exec::StdoutStatus::PipeClosed {
                return Ok(exec::pipe_closed_exit());
            }
            (result_str, tier)
        }
    };

    super::finalize_git_output_owned(
        output.stdout,
        result_str,
        label,
        show_stats,
        rec.with_tier(tier),
        output.duration,
    );
    Ok(ExitCode::SUCCESS)
}

// ============================================================================
// Parser
// ============================================================================

/// The hints that git prints below a heading or a branch line. Each one only
/// tells how to run a command.
const HINTS: &[&str] = &[
    r#"  (use "git add <file>..." to include in what will be committed)"#,
    r#"  (use "git add <file>..." to update what will be committed)"#,
    r#"  (use "git add/rm <file>..." to update what will be committed)"#,
    r#"  (use "git restore <file>..." to discard changes in working directory)"#,
    r#"  (use "git checkout -- <file>..." to discard changes in working directory)"#,
    r#"  (use "git restore --staged <file>..." to unstage)"#,
    r#"  (use "git reset HEAD <file>..." to unstage)"#,
    r#"  (use "git rm --cached <file>..." to unstage)"#,
    r#"  (use "git push" to publish your local commits)"#,
    r#"  (use "git pull" to update your local branch)"#,
    r#"  (use "git pull" if you want to integrate the remote branch with yours)"#,
    r#"  (use "git branch --unset-upstream" to fixup)"#,
];

/// The last lines of git. Each one repeats what the lists above it say.
const FOOTERS: &[&str] = &[
    "nothing to commit, working tree clean",
    "nothing added to commit but untracked files present",
    r#"nothing added to commit but untracked files present (use "git add" to track)"#,
    "no changes added to commit",
    r#"no changes added to commit (use "git add" and/or "git commit -a")"#,
    r#"nothing to commit (create/copy files and use "git add" to track)"#,
];

/// The words of git for a submodule that has changes of its own.
const SUBMODULE_STATES: &[&str] = &["new commits", "modified content", "untracked content"];

#[derive(Clone, Copy)]
enum Section {
    Staged,
    Unstaged,
    Untracked,
}

/// The facts of one long `git status`.
#[derive(Default)]
struct Status {
    branch: String,
    /// The upstream branch and how the branch stands to it.
    tracking: Option<(String, String)>,
    /// Lines that the view shows as git wrote them.
    notes: Vec<String>,
    staged: Vec<String>,
    modified: Vec<String>,
    untracked: Vec<String>,
    renamed: Vec<String>,
}

/// The view of a long `git status`, or `None` if a line has no known form.
fn parse_status(text: &str) -> Option<GitResult> {
    let mut status = Status::default();
    let mut section: Option<Section> = None;
    let mut lines = text.lines();

    while let Some(line) = lines.next() {
        if line.is_empty() {
            section = None;
        } else if let Some(entry) = line.strip_prefix('\t') {
            status.add_entry(section?, entry)?;
        } else if let Some(branch) = line.strip_prefix("On branch ") {
            status.branch = branch.to_string();
        } else if line == "Changes to be committed:" {
            section = Some(Section::Staged);
        } else if line == "Changes not staged for commit:" {
            section = Some(Section::Unstaged);
        } else if line == "Untracked files:" {
            section = Some(Section::Untracked);
        } else if line.starts_with("Your branch ") {
            // A second branch to compare with has no place in the view.
            if status.tracking.is_some() {
                return None;
            }
            status.tracking = Some(parse_tracking(line, &mut lines)?);
        } else if is_note(line) {
            status.notes.push(line.to_string());
        } else if !HINTS.contains(&line) && !FOOTERS.contains(&line) {
            return None;
        }
    }

    (!status.branch.is_empty()).then(|| status.into_result())
}

/// A state of the repo that the view keeps as one line.
fn is_note(line: &str) -> bool {
    line == "No commits yet"
        || line.starts_with("Your stash currently has ")
        || line.starts_with("You are in a sparse checkout")
}

/// Read a `Your branch …` line, and the line after it if the branches differ.
///
/// Returns the upstream branch and the words for the view.
fn parse_tracking<'a>(
    line: &str,
    rest: &mut impl Iterator<Item = &'a str>,
) -> Option<(String, String)> {
    let (upstream, tail) =
        |prefix: &str| -> Option<(&str, &str)> { line.strip_prefix(prefix)?.split_once('\'') }(
            "Your branch is up to date with '",
        )
        .map(|(upstream, tail)| (upstream, (tail == ".").then(String::new)))
        .or_else(|| {
            let (upstream, tail) = line
                .strip_prefix("Your branch is ahead of '")?
                .split_once('\'')?;
            let count = commit_count(tail.strip_prefix(" by ")?.strip_suffix('.')?)?;
            Some((upstream, Some(format!(" [ahead {count}]"))))
        })
        .or_else(|| {
            let (upstream, tail) = line
                .strip_prefix("Your branch is behind '")?
                .split_once('\'')?;
            let count = tail
                .strip_prefix(" by ")?
                .strip_suffix(", and can be fast-forwarded.")?;
            let count = commit_count(count)?;
            Some((upstream, Some(format!(" [behind {count}]"))))
        })
        .or_else(|| {
            let (upstream, tail) = line
                .strip_prefix("Your branch is based on '")?
                .split_once('\'')?;
            let gone = tail == ", but the upstream is gone.";
            Some((upstream, gone.then(|| " [gone]".to_string())))
        })
        .or_else(|| {
            let upstream = line
                .strip_prefix("Your branch and '")?
                .strip_suffix("' have diverged,")?;
            let counts = rest.next()?.strip_prefix("and have ")?;
            let (ahead, counts) = counts.split_once(" and ")?;
            let (behind, tail) = counts.split_once(' ')?;
            let known = matches!(
                tail,
                "different commits each, respectively." | "different commit each, respectively."
            );
            let ahead: u64 = ahead.parse().ok()?;
            let behind: u64 = behind.parse().ok()?;
            Some((
                upstream,
                known.then(|| format!(" [ahead {ahead}, behind {behind}]")),
            ))
        })?;
    Some((upstream.to_string(), tail?))
}

/// The number in `1 commit` or `N commits`.
fn commit_count(words: &str) -> Option<u64> {
    let (count, noun) = words.split_once(' ')?;
    matches!(noun, "commit" | "commits")
        .then(|| count.parse().ok())
        .flatten()
}

/// Whether git says that a submodule has changes, as `name (modified content)`.
fn has_submodule_state(entry: &str) -> bool {
    entry
        .strip_suffix(')')
        .and_then(|entry| entry.rsplit_once(" ("))
        .is_some_and(|(_, states)| {
            states
                .split(", ")
                .all(|state| SUBMODULE_STATES.contains(&state))
        })
}

impl Status {
    /// Add one `\t` line of a section, or return `None` if its form is not known.
    fn add_entry(&mut self, section: Section, entry: &str) -> Option<()> {
        if let Section::Untracked = section {
            self.untracked.push(entry.to_string());
            return Some(());
        }
        let (kind, path) = entry.split_once(':')?;
        let path = path.trim_start();
        if has_submodule_state(path) {
            return None;
        }
        let letter = match kind {
            "modified" => "M",
            "new file" => "A",
            "deleted" => "D",
            "typechange" => "T",
            "renamed" => "R",
            _ => return None,
        };
        match section {
            Section::Staged if letter == "R" => self.renamed.push(path.to_string()),
            Section::Staged => self.staged.push(format!("{letter} {path}")),
            _ => self.modified.push(format!("{letter} {path}")),
        }
        Some(())
    }

    /// Build the view. It shows each file: a status has no cap.
    fn into_result(self) -> GitResult {
        let groups = [
            ("staged", &self.staged),
            ("modified", &self.modified),
            ("untracked", &self.untracked),
            ("renamed", &self.renamed),
        ];

        let mut details = vec![match &self.tracking {
            Some((upstream, stand)) => format!("branch: {}...{upstream}{stand}", self.branch),
            None => format!("branch: {}", self.branch),
        }];
        details.extend(self.notes.iter().cloned());
        for (name, files) in groups {
            details.extend(files.iter().map(|file| format!("{name}: {file}")));
        }

        let counts: Vec<String> = groups
            .iter()
            .filter(|(_, files)| !files.is_empty())
            .map(|(name, files)| format!("{} {name}", files.len()))
            .collect();
        let summary = if counts.is_empty() {
            "clean".to_string()
        } else {
            counts.join(", ")
        };

        GitResult::new("status".to_string(), summary, details).with_tier("full")
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn view(text: &str) -> String {
        parse_status(text).expect("a known status").to_string()
    }

    #[test]
    fn a_clean_tree_is_one_word() {
        let text = "On branch main\nnothing to commit, working tree clean\n";
        assert_eq!(view(text), "status clean\n branch: main");
    }

    #[test]
    fn each_list_keeps_its_names_and_kinds() {
        let text = concat!(
            "On branch main\n",
            "Changes to be committed:\n",
            "  (use \"git restore --staged <file>...\" to unstage)\n",
            "\tnew file:   a b.rs\n",
            "\trenamed:    old.rs -> new.rs\n",
            "\n",
            "Changes not staged for commit:\n",
            "\tdeleted:    gone.rs\n",
            "\ttypechange: link\n",
            "\n",
            "Untracked files:\n",
            "\tnotes (1).txt\n",
            "\n",
        );
        assert_eq!(
            view(text),
            "status 1 staged, 2 modified, 1 untracked, 1 renamed\n branch: main\n \
             staged: A a b.rs\n modified: D gone.rs\n modified: T link\n \
             untracked: notes (1).txt\n renamed: old.rs -> new.rs"
        );
    }

    #[test]
    fn each_tracking_line_has_its_words() {
        for (lines, words) in [
            ("Your branch is up to date with 'o/m'.", "o/m"),
            (
                "Your branch is ahead of 'o/m' by 1 commit.",
                "o/m [ahead 1]",
            ),
            (
                "Your branch is behind 'o/m' by 2 commits, and can be fast-forwarded.",
                "o/m [behind 2]",
            ),
            (
                "Your branch and 'o/m' have diverged,\nand have 3 and 4 different commits each, respectively.",
                "o/m [ahead 3, behind 4]",
            ),
            (
                "Your branch is based on 'o/m', but the upstream is gone.",
                "o/m [gone]",
            ),
        ] {
            let text = format!("On branch main\n{lines}\n");
            assert_eq!(
                view(&text),
                format!("status clean\n branch: main...{words}")
            );
        }
    }

    #[test]
    fn a_line_of_no_known_form_gives_no_view() {
        for text in [
            "HEAD detached at 1a2b3c4\n",
            "On branch main\nYou have unmerged paths.\n",
            "On branch main\nUnmerged paths:\n\tboth modified:   a\n",
            "On branch main\nYou are currently bisecting, started from branch 'main'.\n",
            "On branch main\n\tmodified:   outside-a-list\n",
            "On branch main\nChanges not staged for commit:\n\tmodified:   lib (new commits)\n",
            "On branch main\nYour branch and 'o/m' refer to different commits.\n",
            "On branch main\nUntracked files not listed (use -u option to show untracked files)\n",
            "## main\n M a.rs\n",
            "",
        ] {
            assert!(parse_status(text).is_none(), "{text:?}");
        }
    }
}
