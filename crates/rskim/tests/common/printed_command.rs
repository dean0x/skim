//! The command that a skim error prints, and a run of it in the shells that a
//! user can paste it into.

use std::path::Path;

use super::search_repo::Run;

/// The shells that must read a printed command in the same way. A machine can
/// have no zsh or no bash, but each unix has `sh`.
#[cfg(unix)]
const SHELLS: [&str; 3] = ["sh", "bash", "zsh"];

/// The command after `; run: ` in the first line of `stderr` that has one.
pub fn printed_command(stderr: &str) -> Option<&str> {
    stderr
        .lines()
        .find_map(|line| line.split_once("; run: "))
        .map(|(_, command)| command)
}

/// Run `command` as typed text in each shell of [`SHELLS`], in `dir`, with the
/// `skim` under test first on PATH and `home` as the sandbox home.
///
/// Every shell must give the same exit code and the same output, apart from the
/// run time in a `--json` result.
#[cfg(unix)]
pub fn run_in_shells(command: &str, dir: &Path, home: &Path) -> Run {
    let mut runs: Vec<(&str, Run)> = Vec::with_capacity(SHELLS.len());
    for shell in SHELLS {
        let output = super::skim_sandboxed_std(home, Path::new(shell))
            .arg("-c")
            .arg(command)
            .current_dir(dir)
            .env("PATH", super::hermetic_path())
            .output();
        let output = match output {
            Ok(output) => output,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && shell != "sh" => {
                eprintln!("{shell} is not on this machine; not checked");
                continue;
            }
            Err(e) => panic!("{shell}: {e}"),
        };
        runs.push((
            shell,
            Run {
                code: output.status.code().unwrap_or(-1),
                stdout: String::from_utf8(output.stdout).expect("utf-8 stdout"),
                stderr: String::from_utf8(output.stderr).expect("utf-8 stderr"),
            },
        ));
    }
    let (_, first) = runs.swap_remove(0);
    for (shell, run) in runs {
        assert_eq!(run.code, first.code, "{shell}: {command}: {run:?}");
        assert_eq!(
            without_run_time(&run.stdout),
            without_run_time(&first.stdout),
            "{shell}: {command}"
        );
        assert_eq!(run.stderr, first.stderr, "{shell}: {command}");
    }
    first
}

/// `text` up to the `duration_ms` field, which is the last one of a search
/// result.
#[cfg(unix)]
fn without_run_time(text: &str) -> &str {
    text.split_once(",\"duration_ms\":")
        .map_or(text, |(before, _)| before)
}
