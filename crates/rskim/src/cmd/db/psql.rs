//! psql handler.
//!
//! The view of an aligned table is the same table without its padding: the
//! names, then each row with a TAB between the values, then the count of rows.
//! It is served only if the whole output is one table: a header, the rule under
//! it, as many rows as the footer counts, and the footer. The rule gives the
//! place of each value, so a `|` inside a value stays in it.
//!
//! Each other output is raw: two results, a value with a line break, a footer of
//! `\timing`, a command tag, another format of psql.

use std::sync::LazyLock;

use regex::Regex;

use crate::output::ParseResult;
use crate::output::canonical::{DbResult, ReportsFailure};
use crate::runner::CommandOutput;

use crate::analytics::CommandType;
use crate::cmd::{ToolRunConfig, run_tool};

const CONFIG: ToolRunConfig<'static> = ToolRunConfig {
    program: "psql",
    env_overrides: &[("PAGER", "cat"), ("PGPAGER", "cat")],
    install_hint: "Install PostgreSQL: https://www.postgresql.org/download/",
    family: "db",
    skip_ansi_strip: true,
    command_type: CommandType::Db,
    expected_exit_codes: &[],
    forward_stderr: true,
    skip_net_savings_guard: false,
    synthesize_success_line: None,
    raw_override: None,
    never_passthrough: false,
};

/// The footer of a result: `(N rows)` or `(1 row)`.
static RE_ROW_COUNT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\((\d+) rows?\)$").unwrap());

/// The rule under the header: `----+------`.
static RE_RULE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-+(?:\+-+)*$").unwrap());

/// Run `skim psql [args...]`.
pub(crate) fn run(
    args: &[String],
    ctx: &crate::cmd::RunContext,
) -> anyhow::Result<std::process::ExitCode> {
    run_tool(CONFIG, args, ctx, |_| {}, parse_impl)
}

fn parse_impl(output: &CommandOutput) -> ParseResult<DbResult> {
    match read_table(&output.stdout) {
        Some(table) => ParseResult::Full(table.complete_if(true)),
        None => ParseResult::Passthrough(output.stdout.clone()),
    }
}

/// The table of `text`, or `None` if `text` is not one whole aligned table.
fn read_table(text: &str) -> Option<DbResult> {
    let mut lines: Vec<&str> = text.lines().collect();
    while lines.last().is_some_and(|line| line.is_empty()) {
        lines.pop();
    }
    let footer = lines.pop()?;
    let count: usize = RE_ROW_COUNT.captures(footer)?[1].parse().ok()?;
    let [header, rule, rows @ ..] = lines.as_slice() else {
        return None;
    };
    // A value with a line break gives more lines than the footer counts.
    if !RE_RULE.is_match(rule) || rows.len() != count {
        return None;
    }
    let widths: Vec<usize> = rule.split('+').map(str::len).collect();
    let columns = fields(header, &widths)?;
    let rows = rows
        .iter()
        .map(|row| fields(row, &widths))
        .collect::<Option<Vec<_>>>()?;

    let right: Vec<bool> = widths
        .iter()
        .enumerate()
        .map(|(i, &width)| is_right_aligned(&rows, i, width))
        .collect();
    let value = |(text, &right): (&&str, &bool)| {
        // In a column of numbers, the spaces at the left are padding. In a
        // column of text, they are a part of the value.
        let value = if right { text.trim() } else { text.trim_end() };
        value.to_string()
    };
    Some(DbResult::new(
        "psql".to_string(),
        format!("query returned {count} row(s)"),
        columns.iter().map(|name| name.trim().to_string()).collect(),
        rows.iter()
            .map(|row| row.iter().zip(&right).map(value).collect())
            .collect(),
        count,
    ))
}

/// The text of each column of a line, without the margin at its left and right.
///
/// The rule under the header gives the width of each column. `None` if a border
/// or a margin is not at its place, or if a value holds a TAB, which is the
/// border of the view.
fn fields<'a>(line: &'a str, widths: &[usize]) -> Option<Vec<&'a str>> {
    if line.contains('\t') {
        return None;
    }
    let mut rest = line;
    let mut fields = Vec::with_capacity(widths.len());
    for (i, &width) in widths.iter().enumerate() {
        if i + 1 == widths.len() {
            // psql does not fill the last column to its width.
            let text = match rest.strip_prefix(' ') {
                Some(text) => text,
                None if rest.is_empty() => rest,
                None => return None,
            };
            fields.push(text);
        } else {
            let end = rest.char_indices().nth(width).map(|(at, _)| at)?;
            let (field, after) = rest.split_at(end);
            fields.push(field.strip_prefix(' ')?.strip_suffix(' ')?);
            rest = after.strip_prefix('|')?;
        }
    }
    Some(fields)
}

/// Whether psql put each value of column `i` at the right: it does so for numbers.
fn is_right_aligned(rows: &[Vec<&str>], i: usize, width: usize) -> bool {
    rows.iter().filter_map(|row| row.get(i)).all(|text| {
        let number = text.trim();
        number.is_empty()
            || (number.parse::<f64>().is_ok()
                && !text.ends_with(' ')
                && text.chars().count() + 2 == width)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shown(text: &str) -> Option<String> {
        read_table(text).map(|table| table.to_string())
    }

    #[test]
    fn each_row_of_a_table_stays() {
        let fixture = include_str!("../../../tests/fixtures/cmd/db/psql_select.txt");

        let table = read_table(fixture).expect("one whole table");

        assert_eq!(table.columns, ["id", "username", "email"]);
        assert_eq!(table.rows.len(), 20);
        assert_eq!(table.rows[0], ["1", "alice", "alice@example.com"]);
    }

    #[test]
    fn an_empty_result_keeps_its_names() {
        let fixture = include_str!("../../../tests/fixtures/cmd/db/psql_empty.txt");

        let table = read_table(fixture).expect("one whole table");

        assert_eq!(table.row_count, 0);
        assert_eq!(table.columns.len(), 3);
    }

    #[test]
    fn a_table_with_one_column_and_an_empty_value() {
        assert_eq!(
            shown(" name \n------\n a\n \n(2 rows)\n").as_deref(),
            Some("name\na\n\n(2 rows)")
        );
    }

    #[test]
    fn an_output_that_is_not_one_whole_table_has_no_view() {
        for text in [
            "",
            "INSERT 0 1\n",
            "some words\n(5 rows)\n",
            // A row is not there.
            " id \n----\n  1\n(2 rows)\n",
            // A border is not at its place.
            " id | name \n----+------\n  1  | a\n(1 row)\n",
            // A value with a TAB.
            " id | name \n----+------\n  1 | a\tb\n(1 row)\n",
            // Border style 2.
            "+----+\n| id |\n+----+\n|  1 |\n+----+\n(1 row)\n",
        ] {
            assert_eq!(shown(text), None, "{text:?}");
        }
    }
}
