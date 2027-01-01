//! The row of a view that the after-run hook of Claude Code served.
//!
//! The hook must stay silent and fast, so its write has an open of its own: an
//! existing database only, no migration, one short wait for a lock, no message.

use std::path::Path;
use std::time::Duration;

use rusqlite::config::DbConfig;
use rusqlite::{Connection, DatabaseName, OpenFlags};

use super::{
    AnalyticsDb, Caller, CommandType, Delivery, RawBasis, RunOrigin, TextChars, TokenSavingsRecord,
    analytics_db_path, count_tokens_bounded, is_safe_session_id, now_unix_secs, savings_percentage,
    schema, sidecar_exists, sqlite_read_only_uri,
};

/// The limit of all waits for a lock in one write.
const LOCK_WAIT: Duration = Duration::from_millis(50);

/// A view that the hook sent, and the text that it replaces.
#[derive(Debug, Clone, Copy)]
pub(crate) struct AfterRunView<'a> {
    pub(crate) raw: &'a str,
    pub(crate) served: &'a str,
    pub(crate) marker: &'a str,
    /// As the hook input gives it. An unsafe value is not stored.
    pub(crate) session_id: Option<&'a str>,
    /// The time that the hook needed for its answer.
    pub(crate) duration: Duration,
}

/// Write one row for `view`. Call it only after the answer is flushed.
///
/// If the write is not possible, there is no row. The cause is not printed, also
/// not with `SKIM_DEBUG=1`, because Claude Code reads the stderr of the hook.
pub(crate) fn record_after_run(view: &AfterRunView<'_>) {
    let _ = analytics_db_path().map(|path| write_row(&path, view));
}

fn write_row(path: &Path, view: &AfterRunView<'_>) -> anyhow::Result<()> {
    let db = open_existing(path)?;
    // Count before the lock, so that no other skim run waits for it.
    let record = record_of(view);
    db.conn.busy_timeout(LOCK_WAIT)?;
    db.conn.execute_batch("BEGIN IMMEDIATE")?;
    // The timeout is for each statement. Only the first one can use it.
    db.conn.busy_timeout(Duration::ZERO)?;
    ensure_columns(&db.conn)?;
    db.record(&record)?;
    db.conn.execute_batch("COMMIT")?;
    Ok(())
}

fn record_of(view: &AfterRunView<'_>) -> TokenSavingsRecord {
    let raw_tokens = count_tokens_bounded(view.raw);
    let compressed_tokens = count_tokens_bounded(view.served) + count_tokens_bounded(view.marker);
    TokenSavingsRecord {
        timestamp: now_unix_secs(),
        command_type: CommandType::AfterRun,
        // The command can hold private text.
        original_cmd: String::new(),
        raw_tokens,
        compressed_tokens,
        savings_pct: savings_percentage(raw_tokens, compressed_tokens),
        duration_ms: view.duration.as_millis() as u64,
        project_path: std::env::current_dir()
            .unwrap_or_default()
            .display()
            .to_string(),
        mode: None,
        language: None,
        parse_tier: None,
        session_id: view
            .session_id
            .filter(|id| is_safe_session_id(id))
            .map(str::to_string),
        delivery: Delivery::default(),
        basis: RawBasis::NotRecorded,
        chars: Some(TextChars {
            raw: view.raw.chars().count(),
            view: view.served.chars().count() + view.marker.chars().count(),
        }),
        // Only Claude Code has this hook, so the environment is not asked.
        origin: RunOrigin {
            caller: Some(Caller::ClaudeCode),
            ..RunOrigin::current()
        },
    }
}

/// Open a database that can take the row. On an error, no file is new.
fn open_existing(path: &Path) -> anyhow::Result<AnalyticsDb> {
    let file = path.canonicalize()?;
    anyhow::ensure!(file.is_file(), "Expected an analytics database file");
    match (
        sidecar_exists(&file, "-wal")?,
        sidecar_exists(&file, "-shm")?,
    ) {
        (true, true) => {}
        // SQLite makes both files at the first statement on a WAL database, and
        // they would stay. So first find out if the database can take the row.
        (false, false) => check_columns(&file)?,
        _ => anyhow::bail!("Incomplete analytics WAL sidecars"),
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    // SQLite opens a write-protected file for reads only, with no error.
    anyhow::ensure!(
        !conn.is_readonly(DatabaseName::Main)?,
        "Read-only analytics database"
    );
    // The hook must not do the checkpoint of an earlier run. A commit still runs
    // one when the WAL file is large, so the file has a limit.
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    Ok(AnalyticsDb {
        conn,
        closed_wal: None,
    })
}

/// Check that the row fits, on a connection that takes no lock and makes no file.
fn check_columns(file: &Path) -> anyhow::Result<()> {
    let conn = Connection::open_with_flags(
        sqlite_read_only_uri(file, "immutable=1")?,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI,
    )?;
    ensure_columns(&conn)?;
    conn.prepare(AnalyticsDb::INSERT_ROW)?;
    Ok(())
}

/// The normal write refuses a column of another type in its migration. This write
/// runs no migration, so it asks.
fn ensure_columns(conn: &Connection) -> anyhow::Result<()> {
    anyhow::ensure!(
        schema::has_additive_columns(conn)?,
        "The analytics database does not have the columns of this row"
    );
    Ok(())
}
