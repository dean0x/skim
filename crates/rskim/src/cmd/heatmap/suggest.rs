//! The corrected command that an error of `skim heatmap` prints.
//!
//! The command is built from the arguments of the user, and only for the
//! mistakes in this list:
//! - `--tokens` without `--map`;
//! - an unknown flag that names a path (`--root DIR FILE`, `-C DIR FILE`,
//!   `--file FILE`, or a file whose name starts with `-`): the command gives
//!   the absolute path (#700);
//! - a folder where a card takes a file;
//! - a path that skim joined to the cwd, when HEAD has the file at the
//!   repository root (#700).
//!
//! A wrong command is worse than no command. So skim parses the corrected
//! arguments again and checks the paths. When one check fails, there is no
//! command and the error keeps its text.

use std::path::Path;

use super::args::{VALUE_FLAG_TABLE, apply_boolean_flag, parse_args};
use super::card::{self, CardFailure, FromCwd, TargetError};
use super::git_source::GitDataSource;
use super::noise::is_non_code_path;
use super::types::HeatmapArgs;
use crate::output::shell_command;

/// The unknown flags that name the folder of the file arguments.
const FOLDER_FLAGS: [&str; 2] = ["--root", "-C"];

/// The unknown flag that names a file argument.
const FILE_FLAG: &str = "--file";

/// One flag with its value, or one path.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Part {
    Flag(Vec<String>),
    /// `--tokens` with its value.
    Tokens(Vec<String>),
    File(String),
    /// The value of one of [`FOLDER_FLAGS`].
    Folder(String),
    /// A path that the user gave as an unknown flag.
    FlagPath(String),
}

/// Read `args` as [`parse_args`] does. `None` for an unknown flag that names
/// no path, and for a flag with no value.
fn read_parts(args: &[String], cwd: &Path) -> Option<Vec<Part>> {
    let mut parts = Vec::with_capacity(args.len());
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let (name, attached) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (arg, None),
        };
        let takes_value = VALUE_FLAG_TABLE.iter().any(|spec| spec.name == name)
            || FOLDER_FLAGS.contains(&name)
            || name == FILE_FLAG;
        if takes_value {
            let value = match attached {
                Some(value) => value.to_owned(),
                None => args.get(i + 1)?.clone(),
            };
            let end = i + if attached.is_some() { 1 } else { 2 };
            let words = || args[i..end].to_vec();
            parts.push(match name {
                "--tokens" => Part::Tokens(words()),
                FILE_FLAG => Part::FlagPath(value),
                _ if FOLDER_FLAGS.contains(&name) => Part::Folder(value),
                _ => Part::Flag(words()),
            });
            i = end;
            continue;
        }
        let is_switch = apply_boolean_flag(&mut HeatmapArgs::default(), arg).ok()?;
        parts.push(if is_switch {
            Part::Flag(vec![arg.to_owned()])
        } else if !arg.starts_with('-') {
            Part::File(arg.to_owned())
        } else if tracked_place(cwd, arg).is_some() {
            Part::FlagPath(arg.to_owned())
        } else {
            return None;
        });
        i += 1;
    }
    Some(parts)
}

/// The absolute path of the file `arg` below `folder`. `None` when it is not a
/// regular file on disk, or when no folder above it holds a `.git` entry.
///
/// The folder part is canonical, because a card refuses an absolute path
/// through a symlinked folder.
fn tracked_place(folder: &Path, arg: &str) -> Option<String> {
    let path = folder.join(arg);
    let parent = path.parent()?.canonicalize().ok()?;
    let file = parent.join(path.file_name()?);
    let is_file = file.symlink_metadata().ok()?.is_file();
    let in_repo = parent.ancestors().any(|dir| dir.join(".git").exists());
    (is_file && in_repo).then(|| file.to_str().map(str::to_owned))?
}

/// The command line `argv`, when `skim heatmap` accepts it.
fn command(argv: &[String]) -> Option<String> {
    parse_args(argv).ok()?;
    shell_command(&["skim", "heatmap"], argv)
}

/// The command for a usage error of `args`.
pub(super) fn usage_command(args: &[String]) -> Option<String> {
    let cwd = std::env::current_dir().ok()?;
    usage_command_in(args, &cwd)
}

fn usage_command_in(args: &[String], cwd: &Path) -> Option<String> {
    let parts = read_parts(args, cwd)?;
    let folders: Vec<&String> = parts
        .iter()
        .filter_map(|part| match part {
            Part::Folder(dir) => Some(dir),
            _ => None,
        })
        .collect();
    let folder = match folders[..] {
        [] => None,
        [dir] => Some(cwd.join(dir)),
        _ => return None,
    };
    let has_flag = |name: &str| {
        parts.iter().any(|part| {
            matches!(part, Part::Flag(words)
                if words[0].split('=').next() == Some(name))
        })
    };
    // With another folder, skim cannot know where --path starts.
    if folder.is_some() && has_flag("--path") {
        return None;
    }
    let names_file = |part: &Part| matches!(part, Part::File(_) | Part::FlagPath(_));
    let has_files = parts.iter().any(names_file);
    if folder.is_some() && !has_files {
        return None;
    }

    let mut argv = Vec::with_capacity(args.len() + 1);
    let mut any_on_disk = false;
    for part in &parts {
        match part {
            Part::Flag(words) => argv.extend_from_slice(words),
            Part::Tokens(words) if has_flag("--map") => argv.extend_from_slice(words),
            // The budget is for the map only. File cards have their own caps.
            Part::Tokens(_) if has_files => {}
            Part::Tokens(words) => {
                argv.push("--map".to_owned());
                argv.extend_from_slice(words);
            }
            Part::Folder(_) => {}
            Part::File(file) | Part::FlagPath(file) if folder.is_some() => {
                argv.push(tracked_place(folder.as_deref()?, file)?);
                any_on_disk = true;
            }
            Part::FlagPath(file) => {
                argv.push(tracked_place(cwd, file)?);
                any_on_disk = true;
            }
            Part::File(file) => {
                let path = cwd.join(file);
                // A folder gives no card.
                if path.is_dir() {
                    return None;
                }
                any_on_disk |= path.is_file();
                argv.push(file.clone());
            }
        }
    }
    if has_files && !any_on_disk {
        return None;
    }
    command(&argv)
}

/// The command for each of `failures`, in the same order. `typed` is the whole
/// command line of the user, or empty when the cards do not come from the
/// repository of the cwd; then there is no command.
pub(super) fn card_commands(
    source: &dyn GitDataSource,
    typed: &[String],
    failures: &[CardFailure],
) -> Vec<Option<String>> {
    let is_candidate = |failure: &CardFailure| {
        matches!(
            &failure.error,
            TargetError::Root(_)
                | TargetError::Folder { at_head: true, .. }
                | TargetError::NotCommitted {
                    from_cwd: Some(FromCwd {
                        at_root: Some(_),
                        ..
                    }),
                    ..
                }
        )
    };
    let none = || vec![None; failures.len()];
    if typed.is_empty() || !failures.iter().any(is_candidate) {
        return none();
    }
    let (Ok(root), Ok(prefix), Some(parts)) = (
        source.get_repo_root(),
        source.show_prefix(),
        read_parts(typed, Path::new("")),
    ) else {
        return none();
    };
    let run = CardRun {
        root: &root,
        prefix: &prefix,
        parts: &parts,
        failures,
    };
    failures.iter().map(|f| run.command_for(f)).collect()
}

/// A card run with failed arguments.
struct CardRun<'a> {
    root: &'a str,
    prefix: &'a str,
    parts: &'a [Part],
    failures: &'a [CardFailure],
}

impl CardRun<'_> {
    fn command_for(&self, failure: &CardFailure) -> Option<String> {
        match &failure.error {
            TargetError::Root(_) => self.root_command(failure.index),
            TargetError::Folder { at_head: true, .. } => self.folder_command(failure.index),
            TargetError::NotCommitted {
                from_cwd: Some(from_cwd),
                ..
            } if from_cwd.at_root.is_some() => self.absolute_command(),
            _ => None,
        }
    }

    /// The file argument number `index`, as typed.
    fn file(&self, index: usize) -> Option<&str> {
        self.parts
            .iter()
            .filter_map(|part| match part {
                Part::File(file) => Some(file.as_str()),
                _ => None,
            })
            .nth(index)
    }

    /// The flags of the run without its files, with `scope` where the first
    /// file was. `None` when the user already gives `--path`.
    fn view_command(&self, scope: &[&str]) -> Option<String> {
        let mut argv = Vec::with_capacity(self.parts.len() + scope.len());
        let mut placed = false;
        for part in self.parts {
            match part {
                Part::Flag(words) => argv.extend_from_slice(words),
                Part::File(_) if !placed => {
                    argv.extend(scope.iter().map(|&word| word.to_owned()));
                    placed = true;
                }
                Part::File(_) => {}
                Part::Tokens(_) | Part::Folder(_) | Part::FlagPath(_) => return None,
            }
        }
        let paths = argv
            .iter()
            .filter(|word| *word == "--path" || word.starts_with("--path="));
        if paths.count() > usize::from(scope.first() == Some(&"--path")) {
            return None;
        }
        command(&argv)
    }

    /// The view of the whole repository, for an argument that names its root.
    fn root_command(&self, index: usize) -> Option<String> {
        // The root of another repository gives the same error, but the
        // command reads the repository of the cwd.
        let refused = card::normalise_target(self.file(index)?, self.root, self.prefix);
        matches!(refused, Err(TargetError::Root(_)))
            .then(|| self.view_command(&[]))
            .flatten()
    }

    /// The view of one folder. git reads `--path` from the cwd.
    fn folder_command(&self, index: usize) -> Option<String> {
        let typed = self.file(index)?;
        let folder = card::normalise_target(typed, self.root, self.prefix).ok()?;
        if self.prefix.is_empty() {
            return self.view_command(&["--path", &folder]);
        }
        // The rule that keeps the files of a non-code folder reads --path as
        // typed, so it does not see one from a subfolder of the repository.
        let given = Part::Flag(vec!["--include-docs".to_owned()]);
        if is_non_code_path(&folder) && !self.parts.contains(&given) {
            return self.view_command(&["--path", typed, "--include-docs"]);
        }
        self.view_command(&["--path", typed])
    }

    /// The run with the absolute path of each argument that HEAD has at the
    /// repository root.
    fn absolute_command(&self) -> Option<String> {
        let at_root = |index: usize| {
            self.failures
                .iter()
                .find_map(|failure| match &failure.error {
                    TargetError::NotCommitted {
                        from_cwd: Some(from_cwd),
                        ..
                    } if failure.index == index => from_cwd.at_root.as_deref(),
                    _ => None,
                })
        };
        let mut argv = Vec::with_capacity(self.parts.len());
        let mut index = 0;
        for part in self.parts {
            match part {
                Part::Flag(words) => argv.extend_from_slice(words),
                Part::File(file) => {
                    argv.push(match at_root(index) {
                        Some(path) => format!("{}/{path}", self.root),
                        None => file.clone(),
                    });
                    index += 1;
                }
                Part::Tokens(_) | Part::Folder(_) | Part::FlagPath(_) => return None,
            }
        }
        command(&argv)
    }
}
