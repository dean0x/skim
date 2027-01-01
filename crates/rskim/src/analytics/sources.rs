//! The totals that `skim stats` shows for each source of text.
//!
//! The sources stay apart: a read of a file and the output of a command replace
//! different texts, so a sum over them has no meaning.

use rusqlite::Connection;
use serde::Serialize;

use super::agent_text::{RowText, TextSize, agent_text};
use super::{CommandType, schema};

/// Where the text of a row comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Commands,
    AfterRun,
    FileReads,
}

impl Source {
    pub(super) fn of(command_type: &str) -> Self {
        if command_type == CommandType::File.as_str() {
            Self::FileReads
        } else if command_type == CommandType::AfterRun.as_str() {
            Self::AfterRun
        } else {
            Self::Commands
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Commands => "Commands",
            Self::AfterRun => "Views after a run",
            Self::FileReads => "File reads",
        }
    }
}

/// One value for each source.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct BySource<T> {
    pub(crate) commands: T,
    pub(crate) after_run: T,
    pub(crate) file_reads: T,
}

impl<T> BySource<T> {
    pub(super) fn get_mut(&mut self, source: Source) -> &mut T {
        match source {
            Source::Commands => &mut self.commands,
            Source::AfterRun => &mut self.after_run,
            Source::FileReads => &mut self.file_reads,
        }
    }

    pub(crate) fn each(&self) -> [(Source, &T); 3] {
        [
            (Source::Commands, &self.commands),
            (Source::AfterRun, &self.after_run),
            (Source::FileReads, &self.file_reads),
        ]
    }
}

/// Tokens that skim did not send. A negative number: skim sent more.
///
/// The two numbers of the runs cover the same runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct SourceTotals {
    pub(crate) runs: u64,
    /// Against the full text: for a read of a window, the whole file.
    pub(crate) not_sent_full_text: i128,
    /// Against the text that the agent would get without skim.
    pub(crate) not_sent_agent_text: i128,
    pub(crate) other_rows: OtherRows,
}

/// Rows for which nothing tells what the agent would get: older rows, and rows
/// whose text nobody measured.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct OtherRows {
    pub(crate) rows: u64,
    pub(crate) not_sent_full_text: i128,
}

/// When the count of the text for the agent began in this database.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct CountStart {
    /// Unix seconds.
    pub(crate) at: i64,
    /// The day of `at` in UTC.
    pub(crate) date: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) skim_version: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub(crate) struct SourceReport {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) counted_from: Option<CountStart>,
    #[serde(flatten)]
    pub(crate) totals: BySource<SourceTotals>,
}

impl SourceReport {
    /// Read the rows in the order of their runs, and keep one run in memory.
    pub(super) fn query(conn: &Connection, since: Option<i64>) -> anyhow::Result<Self> {
        let mut stmt = conn.prepare(&select_rows(conn, since)?)?;
        let mut rows = stmt.query(rusqlite::params_from_iter(since))?;
        let mut totals = BySource::default();
        let mut run = Run::default();
        while let Some(row) = rows.next()? {
            let part = Part::read(row)?;
            let Some(id) = row.get_ref("run_id")?.as_str_or_null()? else {
                part.add_to_other_rows(&mut totals);
                continue;
            };
            let caller = row.get_ref("caller")?.as_str_or_null()?;
            if run.id != id {
                run.add_to(&mut totals);
                run = Run::new(id, caller);
            }
            run.push(part, caller);
        }
        run.add_to(&mut totals);
        Ok(Self {
            counted_from: CountStart::read(conn),
            totals,
        })
    }
}

/// If one column of the facts is missing, each `run_id` is NULL: a part of the
/// facts would give a wrong number.
fn select_rows(conn: &Connection, since: Option<i64>) -> anyhow::Result<String> {
    let has_facts = schema::has_run_facts(conn)?;
    let facts = if has_facts {
        "CASE raw_basis WHEN 'window' THEN window_raw_tokens ELSE raw_tokens END AS asked_tokens,
         run_id, caller, raw_chars, view_chars"
    } else {
        "NULL AS asked_tokens,
         NULL AS run_id, NULL AS caller, NULL AS raw_chars, NULL AS view_chars"
    };
    // A period never cuts a run: a part of its rows would give a wrong size.
    let period = match (since, has_facts) {
        (None, _) => "",
        (Some(_), false) => "WHERE timestamp >= ?1",
        (Some(_), true) => {
            "WHERE timestamp >= ?1 OR run_id IN
               (SELECT run_id FROM token_savings WHERE timestamp >= ?1 AND run_id IS NOT NULL)"
        }
    };
    Ok(format!(
        "SELECT command_type, raw_tokens, compressed_tokens, {facts}
         FROM token_savings {period} ORDER BY run_id"
    ))
}

/// One stored row.
struct Part {
    source: Source,
    raw_tokens: Option<u64>,
    view_tokens: Option<u64>,
    /// The raw text that the agent asked for: the window if the row has one.
    asked_tokens: Option<u64>,
    raw_chars: Option<u64>,
    view_chars: Option<u64>,
}

impl Part {
    fn read(row: &rusqlite::Row<'_>) -> anyhow::Result<Self> {
        Ok(Self {
            source: Source::of(row.get_ref("command_type")?.as_str()?),
            raw_tokens: row.get("raw_tokens")?,
            view_tokens: row.get("compressed_tokens")?,
            asked_tokens: row.get("asked_tokens")?,
            raw_chars: row.get("raw_chars")?,
            view_chars: row.get("view_chars")?,
        })
    }

    fn not_sent_full_text(&self) -> i128 {
        match (self.raw_tokens, self.view_tokens) {
            (Some(raw), Some(view)) => i128::from(raw) - i128::from(view),
            _ => 0,
        }
    }

    fn text(&self) -> Option<RowText> {
        Some(RowText {
            raw: TextSize {
                tokens: self.asked_tokens?,
                chars: self.raw_chars,
            },
            view: TextSize {
                tokens: self.view_tokens?,
                chars: self.view_chars,
            },
        })
    }

    fn add_to_other_rows(&self, totals: &mut BySource<SourceTotals>) {
        let other = &mut totals.get_mut(self.source).other_rows;
        other.rows += 1;
        other.not_sent_full_text += self.not_sent_full_text();
    }
}

/// The rows of one process.
#[derive(Default)]
struct Run {
    id: String,
    caller: Option<String>,
    one_caller: bool,
    parts: Vec<Part>,
}

impl Run {
    fn new(id: &str, caller: Option<&str>) -> Self {
        Self {
            id: id.to_owned(),
            caller: caller.map(str::to_owned),
            one_caller: true,
            parts: Vec::new(),
        }
    }

    fn push(&mut self, part: Part, caller: Option<&str>) {
        self.one_caller &= self.caller.as_deref() == caller;
        self.parts.push(part);
    }

    /// The source and the tokens that skim did not send of the agent's text.
    ///
    /// The limit is for the whole run, so nothing can divide the text of a run
    /// that has two sources.
    fn measure(&self) -> Option<(Source, i128)> {
        let source = self.parts.first()?.source;
        if !self.one_caller || self.parts.iter().any(|part| part.source != source) {
            return None;
        }
        let texts: Vec<RowText> = self.parts.iter().map(Part::text).collect::<Option<_>>()?;
        let text = agent_text(self.caller.as_deref(), &texts)?;
        Some((
            source,
            i128::from(text.without_skim) - i128::from(text.with_skim),
        ))
    }

    fn add_to(&self, totals: &mut BySource<SourceTotals>) {
        let Some((source, not_sent_agent_text)) = self.measure() else {
            for part in &self.parts {
                part.add_to_other_rows(totals);
            }
            return;
        };
        let total = totals.get_mut(source);
        total.runs += 1;
        total.not_sent_agent_text += not_sent_agent_text;
        total.not_sent_full_text += self
            .parts
            .iter()
            .map(Part::not_sent_full_text)
            .sum::<i128>();
    }
}

impl CountStart {
    /// `None` if the database has no mark. A mark that skim cannot read is no
    /// reason to refuse the report.
    fn read(conn: &Connection) -> Option<Self> {
        let mark = |key: &str| -> Option<i64> {
            conn.query_row(
                "SELECT value FROM analytics_meta WHERE key = ?1",
                [key],
                |row| row.get(0),
            )
            .ok()
        };
        // A rebuild of the table removed each count before its mark.
        let at = mark(schema::AGENT_TEXT_OPENED_AT).max(mark(schema::AGENT_TEXT_RESET_AT))?;
        let date = conn
            .query_row("SELECT date(?1, 'unixepoch')", [at], |row| row.get(0))
            .ok()?;
        let skim_version = mark(schema::AGENT_TEXT_OPENED_VERSION)
            .filter(|number| *number > 0)
            .map(schema::version_text);
        Some(Self {
            at,
            date,
            skim_version,
        })
    }
}
