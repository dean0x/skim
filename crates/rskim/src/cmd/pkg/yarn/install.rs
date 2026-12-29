use std::process::ExitCode;
use std::sync::LazyLock;

use regex::Regex;

use crate::cmd::execution::knows_fields;
use crate::output::ParseResult;
use crate::output::canonical::{PkgOperation, PkgResult};
use crate::runner::CommandOutput;

use super::combine_output;

// ============================================================================
// Static regex patterns
// ============================================================================

/// The lines of `yarn install` of yarn 1. It gives no count of the packages.
const INSTALL_TEXT: super::super::InstallText = super::super::InstallText {
    tool: "yarn",
    progress: &RE_YARN_PROGRESS,
    change: &RE_YARN_CHANGE,
    end: &RE_YARN_DONE,
};

/// The events of `yarn install --json`, as [`text_of_events`] gives them.
const INSTALL_EVENTS: super::super::InstallText = super::super::InstallText {
    end: &RE_YARN_SUCCESS,
    ..INSTALL_TEXT
};

static RE_YARN_PROGRESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:yarn install v\S+|\[\d/\d\] .*\.\.\.|",
        r"success Already up-to-date\.|(?:✨ +)?Done in [\d.]+m?s\.)$",
    ))
    .expect("valid regex")
});

static RE_YARN_CHANGE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^success Saved (?:lockfile\.$|\d+ new dependenc)").expect("valid regex")
});

static RE_YARN_SAVED: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"success Saved lockfile").expect("valid regex"));
static RE_YARN_WARNING: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^warning\s+(.+)").expect("valid regex"));
static RE_YARN_SUCCESS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^success ").expect("valid regex"));
static RE_YARN_DONE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"Done in \d+").expect("valid regex"));

pub(super) fn run_install(
    subcommand: &str,
    args: &[String],
    show_stats: bool,
    _json_output: bool,
    rec: crate::analytics::RecordingContext<'_>,
) -> anyhow::Result<ExitCode> {
    super::run_pkg_subcommand(
        super::PkgSubcommandConfig {
            program: "yarn",
            subcommand,
            stdin: crate::cmd::stdin_wait::StdinRead::ToEof,
            expected_exit_codes: &[1],
            forward_stderr: false,
            env_overrides: &[("NO_COLOR", "1")],
            install_hint: "Install Yarn: npm install -g yarn",
        },
        args,
        show_stats,
        rec,
        |_cmd_args| {
            // yarn install has no useful --json for install output in v1 classic
        },
        parse_install,
    )
}

fn parse_install(output: &CommandOutput) -> ParseResult<PkgResult> {
    // Tier 1: NDJSON (yarn --json per-line)
    if output.stdout.trim_start().starts_with('{') {
        return match text_of_events(&output.stdout).and_then(|stdout| {
            let events = CommandOutput {
                stdout,
                stderr: output.stderr.clone(),
                ..*output
            };
            passed_view(&INSTALL_EVENTS, &events)
        }) {
            Some(result) => ParseResult::Full(result),
            None => ParseResult::Passthrough(output.stdout.clone()),
        };
    }

    if let Some(result) = passed_view(&INSTALL_TEXT, output) {
        return ParseResult::Full(result);
    }

    // Tier 2: Regex on text
    let combined = combine_output(output);
    if let Some(result) = try_parse_regex(&combined) {
        return ParseResult::Degraded(
            result,
            vec!["yarn install: structured parse failed, using regex".to_string()],
        );
    }

    // Tier 3: Passthrough
    ParseResult::Passthrough(combined.into_owned())
}

/// yarn 1 prints no count of the packages, so the first line gives none.
fn passed_view(text: &super::super::InstallText, output: &CommandOutput) -> Option<PkgResult> {
    super::super::passed_install(text, output, |_| (0, 0))
        .map(|result| result.with_summary("yarn install OK"))
}

/// The events of `yarn install --json` as the lines that yarn prints without `--json`.
///
/// Each line is one event: `{"type":"step","data":{"message":"Resolving packages",
/// "current":1,"total":4}}` or `{"type":"success","data":"Saved lockfile."}`. `None` for
/// an event or a field that skim does not know, for example an error, and for a run
/// that does not end with a success.
fn text_of_events(stdout: &str) -> Option<String> {
    let mut text = String::new();
    let mut ended = false;
    for line in stdout.lines().filter(|line| !line.trim().is_empty()) {
        let event: serde_json::Value = serde_json::from_str(line).ok()?;
        if !knows_fields(&event, &["type", "data"]) {
            return None;
        }
        let kind = event.get("type")?.as_str()?;
        let data = event.get("data")?;
        match kind {
            "step" if knows_fields(data, &["message", "current", "total"]) => {
                let number = |field| data.get(field).and_then(serde_json::Value::as_u64);
                let message = data.get("message")?.as_str()?;
                let (current, total) = (number("current")?, number("total")?);
                text.push_str(&format!("[{current}/{total}] {message}...\n"));
            }
            "info" | "success" | "warning" => {
                text.push_str(&format!("{kind} {}\n", data.as_str()?));
            }
            _ => return None,
        }
        ended = kind == "success";
    }
    ended.then_some(text)
}

fn try_parse_regex(text: &str) -> Option<PkgResult> {
    // Detect yarn output by looking for "Done in N" or "success Saved"
    if !RE_YARN_DONE.is_match(text) && !RE_YARN_SAVED.is_match(text) {
        return None;
    }

    let saved_lockfile = RE_YARN_SAVED.is_match(text);
    let warnings = RE_YARN_WARNING.find_iter(text).count();

    Some(PkgResult::new(
        "yarn".to_string(),
        PkgOperation::Install {
            added: 0,
            removed: 0,
            changed: 0,
            warnings,
        },
        saved_lockfile || warnings == 0,
        vec![],
    ))
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output::canonical::ReportsFailure;

    const YARN_INSTALL_NDJSON: &str = r#"{"type":"step","data":{"message":"Resolving packages","current":1,"total":4}}
{"type":"step","data":{"message":"Fetching packages","current":2,"total":4}}
{"type":"step","data":{"message":"Linking dependencies","current":3,"total":4}}
{"type":"info","data":"Resolved 42 packages"}
{"type":"warning","data":"unmet peer dependency react@>=16"}
{"type":"success","data":"Saved lockfile"}
{"type":"success","data":"Saved 42 new packages."}"#;

    const YARN_INSTALL_TEXT: &str = "yarn install v1.22.19\n[1/4] Resolving packages...\n[2/4] Fetching packages...\n[3/4] Linking dependencies...\n[4/4] Building fresh packages...\nsuccess Saved lockfile.\nDone in 3.45s.\n";

    fn passed(stdout: &str) -> CommandOutput {
        CommandOutput {
            stdout: stdout.to_string(),
            stderr: String::new(),
            exit_code: Some(0),
            duration: std::time::Duration::ZERO,
        }
    }

    #[test]
    fn test_yarn_install_tier1_ndjson() {
        let ParseResult::Full(result) = parse_install(&passed(YARN_INSTALL_NDJSON)) else {
            panic!("expected Full");
        };
        assert!(result.is_complete());
        assert_eq!(
            result.to_string(),
            "yarn install OK\n info Resolved 42 packages\n \
             warning unmet peer dependency react@>=16\n success Saved lockfile\n \
             success Saved 42 new packages."
        );
    }

    #[test]
    fn events_without_a_proof_stay_as_they_are() {
        let step =
            r#"{"type":"step","data":{"message":"Resolving packages","current":1,"total":4}}"#;
        let saved = r#"{"type":"success","data":"Saved lockfile."}"#;
        for events in [
            // The run did not end.
            step.to_string(),
            format!("{saved}\n{step}"),
            format!("{}\n{saved}", r#"{"type":"error","data":"Done in 1s"}"#),
            format!("{}\n{saved}", r#"{"type":"tree","data":{"trees":[]}}"#),
            format!("{}\n{saved}", r#"{"type":"info","data":"a","cause":"b"}"#),
            format!("{saved}\nno event"),
        ] {
            let ParseResult::Passthrough(text) = parse_install(&passed(&events)) else {
                panic!("expected Passthrough: {events}");
            };
            assert_eq!(text, events);
        }
    }

    #[test]
    fn test_yarn_install_tier2_regex() {
        let result = try_parse_regex(YARN_INSTALL_TEXT);
        assert!(result.is_some(), "Expected regex parse to succeed");
        let r = result.unwrap();
        let s = format!("{r}");
        assert!(s.contains("yarn install"), "Display: {s}");
    }

    #[test]
    fn test_yarn_install_tier3_passthrough() {
        let output = CommandOutput {
            stdout: "completely random output".to_string(),
            stderr: String::new(),
            exit_code: Some(1),
            duration: std::time::Duration::ZERO,
        };
        let result = parse_install(&output);
        assert!(
            result.is_passthrough(),
            "Expected Passthrough, got {}",
            result.tier_name()
        );
    }
}
