//! The reporter that gives the text of a vitest run.
//!
//! Skim adds a reporter for its report, and vitest then prints no text of its own. So skim
//! also names the reporter that plain vitest chooses for its text: from version 4.1 on
//! `agent` in an AI agent, else `default`. `agent` prints the failed tests, each error and
//! the totals, but not what a passed test printed.

use std::ffi::OsString;
use std::io::IsTerminal;
use std::path::Path;

use crate::cmd::safe_fs::{BoundedFile, read_regular_bounded};
use crate::runner::node_package_file;

/// Largest `package.json` or config that skim reads.
const MAX_FILE_BYTES: u64 = 1024 * 1024;

/// Most folders where skim looks for the config: the folder of the run and 63 parents.
const MAX_CONFIG_FOLDERS: usize = 64;

/// The names of a config of vitest, in the order of vitest.
const CONFIG_NAMES: [&str; 12] = [
    "vitest.config.ts",
    "vitest.config.mts",
    "vitest.config.cts",
    "vitest.config.js",
    "vitest.config.mjs",
    "vitest.config.cjs",
    "vite.config.ts",
    "vite.config.mts",
    "vite.config.cts",
    "vite.config.js",
    "vite.config.mjs",
    "vite.config.cjs",
];

/// The variables that tell vitest of an agent, if they are not empty. The list and
/// [`in_agent`] are the rule of `std-env` 4.3, the library that vitest 4.1 and 5 use.
const AGENT_VARIABLES: [&str; 15] = [
    "AI_AGENT",
    "CLAUDECODE",
    "CLAUDE_CODE",
    "REPL_ID",
    "GEMINI_CLI",
    "CODEX_SANDBOX",
    "CODEX_THREAD_ID",
    "OPENCODE",
    "AUGMENT_AGENT",
    "GOOSE_PROVIDER",
    "JUNIE_DATA",
    "JUNIE_SHIM_PATH",
    "COPILOT_AGENT",
    "COPILOT_CLI",
    "CURSOR_AGENT",
];

/// The reporter that plain vitest chooses for a run with `args`. It is `default` if the
/// version is not known, because a vitest without the reporter `agent` stops with an
/// error. It is also `default` if the config of the project can choose the reporters.
pub(super) fn text_reporter(args: &[String]) -> &'static str {
    #[allow(clippy::disallowed_methods)] // a check of the stream, no write
    let to_terminal = std::io::stdout().is_terminal();
    let is_agent = in_agent(|name| std::env::var_os(name), to_terminal);
    if is_agent
        && installed_version().is_some_and(|version| has_agent_reporter(&version))
        && !config_can_choose(args)
    {
        "agent"
    } else {
        "default"
    }
}

fn in_agent(variable: impl Fn(&str) -> Option<OsString>, to_terminal: bool) -> bool {
    let holds = |name: &str, texts: &[&str]| {
        let value = variable(name).unwrap_or_default();
        let value = value.to_string_lossy();
        texts.iter().any(|text| value.contains(text))
    };
    AGENT_VARIABLES
        .iter()
        .any(|name| variable(name).is_some_and(|value| !value.is_empty()))
        || holds("PATH", &[".pi/agent", ".pi\\agent"])
        || holds("EDITOR", &["devin"])
        || (!to_terminal && holds("TERM_PROGRAM", &["kiro"]))
}

/// The version of the vitest that skim starts.
fn installed_version() -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Package {
        version: String,
    }
    let text = read_text(&node_package_file("vitest")?)?;
    let package: Package = serde_json::from_str(&text).ok()?;
    Some(package.version)
}

fn read_text(file: &Path) -> Option<String> {
    let (text, _) = read_regular_bounded(file, MAX_FILE_BYTES)
        .and_then(BoundedFile::into_text)
        .ok()?;
    Some(text)
}

/// Whether the config names reporters, or has a part that skim does not read. vitest 4
/// looks for the config in the folder of the run and its parents.
fn config_can_choose(args: &[String]) -> bool {
    let names_a_config = args.iter().any(|arg| {
        let name = arg.split('=').next().unwrap_or(arg);
        matches!(name, "--root" | "-r" | "--config" | "-c")
    });
    let Ok(folder) = std::env::current_dir() else {
        return true;
    };
    if names_a_config {
        return true;
    }
    let config = folder
        .ancestors()
        .take(MAX_CONFIG_FOLDERS)
        .flat_map(|dir| CONFIG_NAMES.map(|name| dir.join(name)))
        .find(|file| file.exists());
    config.is_some_and(|file| {
        read_text(&file)
            .is_none_or(|text| text.contains("reporters") || text.contains("mergeConfig"))
    })
}

/// Versions 4.1 to 5 have the reporter. A test version of 4.1.0 can be without it, and a
/// later main version can remove it.
fn has_agent_reporter(version: &str) -> bool {
    let numbers: Option<Vec<u32>> = version.split('.').map(|part| part.parse().ok()).collect();
    matches!(numbers.as_deref(), Some([4, 1..=u32::MAX, _] | [5, _, _]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_agent_is_known_by_the_variables_that_vitest_reads() {
        let with = |name: &str, value: &str, to_terminal: bool| {
            in_agent(|n| (n == name).then(|| value.into()), to_terminal)
        };
        for name in AGENT_VARIABLES {
            assert!(with(name, "0", true), "{name}");
            assert!(!with(name, "", false), "{name}");
        }
        assert!(with("PATH", "/bin:/home/u/.pi/agent/bin", true));
        assert!(with("EDITOR", "/usr/bin/devin", true));
        assert!(with("TERM_PROGRAM", "kiro", false));
        assert!(!with("TERM_PROGRAM", "kiro", true));

        assert!(!with("PATH", "/bin:/usr/bin", false));
        assert!(!with("EDITOR", "vim", false));
        assert!(!with("TERM_PROGRAM", "iTerm.app", false));
        // No sign for vitest, so plain vitest prints its long text.
        assert!(!with("CLAUDE_CODE_ENTRYPOINT", "cli", false));
    }
}
