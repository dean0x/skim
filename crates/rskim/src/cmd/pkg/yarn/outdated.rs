use std::collections::HashSet;
use std::process::ExitCode;

use serde_json::Value;

use crate::cmd::execution::knows_fields;
use crate::output::ParseResult;
use crate::output::canonical::{PkgOperation, PkgResult, ReportsFailure};
use crate::runner::CommandOutput;

pub(super) fn run_outdated(
    args: &[String],
    show_stats: bool,
    _json_output: bool,
    rec: crate::analytics::RecordingContext<'_>,
) -> anyhow::Result<ExitCode> {
    super::run_pkg_subcommand(
        super::PkgSubcommandConfig {
            program: "yarn",
            subcommand: "outdated",
            stdin: crate::cmd::stdin_wait::StdinRead::IfReady,
            expected_exit_codes: &[1],
            forward_stderr: false,
            env_overrides: &[("NO_COLOR", "1")],
            install_hint: "Install Yarn: npm install -g yarn",
        },
        args,
        show_stats,
        rec,
        |_cmd_args| {},
        parse_outdated,
    )
}

fn parse_outdated(output: &CommandOutput) -> ParseResult<PkgResult> {
    match view_of_events(&output.stdout) {
        Some(result) => ParseResult::Full(result),
        // The table of the text form has no proof.
        None => ParseResult::Passthrough(output.stdout.clone()),
    }
}

/// The view of the events of `yarn outdated --json`: each text of an `info` event, and each
/// cell of the `table` event. `None` for an event, a field, a column or a cell that skim
/// does not know, and for an output without a table.
fn view_of_events(stdout: &str) -> Option<PkgResult> {
    let mut details = Vec::new();
    let mut count = None;
    for line in stdout.lines().filter(|line| !line.trim().is_empty()) {
        let event: Value = serde_json::from_str(line).ok()?;
        if !knows_fields(&event, &["type", "data"]) {
            return None;
        }
        let data = event.get("data")?;
        match event.get("type")?.as_str()? {
            "info" => details.extend(
                data.as_str()?
                    .lines()
                    .map(|line| line.trim_end().to_string()),
            ),
            "table" => {
                let lines = lines_of_table(data)?;
                count = Some(count.unwrap_or(0) + lines.len().saturating_sub(1));
                details.extend(lines);
            }
            _ => return None,
        }
    }
    let operation = PkgOperation::Outdated { count: count? };
    let result = PkgResult::new("yarn".to_string(), operation, true, details);
    Some(result.complete_if(true))
}

/// The columns that skim knows. yarn adds `Workspace` in a repo with workspaces.
const COLUMNS: [&str; 7] = [
    "Package",
    "Current",
    "Wanted",
    "Latest",
    "Package Type",
    "Workspace",
    "URL",
];

/// The head of the table as one line, and one line for each package below it. A table
/// without a package gives no line. `None` if a cell has no clear place in its line.
fn lines_of_table(table: &Value) -> Option<Vec<String>> {
    if !knows_fields(table, &["head", "body"]) {
        return None;
    }
    let head = cells(table.get("head")?)?;
    let mut names = HashSet::new();
    if !head
        .iter()
        .all(|name| COLUMNS.contains(name) && names.insert(*name))
    {
        return None;
    }
    let rows = table.get("body")?.as_array()?;
    let mut lines = Vec::with_capacity(rows.len() + 1);
    if !rows.is_empty() {
        // One word for each column, as in the rows.
        lines.push(head.join(" ").replace("Package Type", "Type"));
    }
    for row in rows {
        let row = cells(row)?;
        // The URL comes last, and it can be empty. Another cell needs its text: a gap
        // would move the cells behind it.
        let (last, others) = row.split_last()?;
        let has_gap = others.iter().any(|cell| cell.is_empty());
        let is_split = row.iter().any(|cell| cell.contains(char::is_whitespace));
        if row.len() != head.len() || has_gap || is_split {
            return None;
        }
        let end = if last.is_empty() { others } else { &row };
        lines.push(end.join(" "));
    }
    Some(lines)
}

/// The texts of one row. `None` for a cell that is no text.
fn cells(row: &Value) -> Option<Vec<&str>> {
    row.as_array()?.iter().map(Value::as_str).collect()
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    const YARN_OUTDATED_NDJSON: &str = r#"{"type":"table","data":{"head":["Package","Current","Wanted","Latest","Package Type","URL"],"body":[["lodash","4.17.19","4.17.21","4.17.21","dependencies",""],["react","17.0.2","17.0.2","18.2.0","dependencies",""]]}}"#;

    #[test]
    fn test_yarn_outdated_tier1_ndjson() {
        let result = view_of_events(YARN_OUTDATED_NDJSON).expect("each part is known");

        assert_eq!(
            result.to_string(),
            "yarn outdated 2 packages\n \
             Package Current Wanted Latest Type URL\n \
             lodash 4.17.19 4.17.21 4.17.21 dependencies\n \
             react 17.0.2 17.0.2 18.2.0 dependencies"
        );
        assert!(result.is_complete());
    }

    #[test]
    fn test_yarn_outdated_tier3_passthrough() {
        let output = CommandOutput {
            stdout: "unrecognized random text".to_string(),
            stderr: String::new(),
            exit_code: Some(0),
            duration: std::time::Duration::ZERO,
        };
        let result = parse_outdated(&output);
        assert!(
            result.is_passthrough(),
            "Expected Passthrough, got {}",
            result.tier_name()
        );
    }
}
