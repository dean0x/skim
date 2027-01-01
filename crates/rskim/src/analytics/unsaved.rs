//! The message for a run that is not in `skim stats`, because the database can not
//! be opened or written. A usual cause is an agent sandbox with a read-only cache
//! folder.
//!
//! A stamp file in the temp folder keeps the message to once a day. If the temp
//! folder is read-only too, skim can not keep the stamp, and the message shows on
//! each run: a lost count is never silent.

use std::io::ErrorKind;
use std::path::Path;
use std::sync::OnceLock;

/// The first error of this process. The recorder threads set it, and [`report`]
/// reads it after they stopped.
static CAUSE: OnceLock<String> = OnceLock::new();

/// Keep the cause of a failed write for [`report`].
pub(super) fn note(error: &anyhow::Error) {
    // The root cause has no path. The outer texts can repeat the one in the line.
    let cause = error.root_cause().to_string();
    let _ = CAUSE.set(cause.lines().next().unwrap_or_default().to_string());
}

/// Print one line if a write of this process failed, at most once a day for each
/// database. It comes after all output of the command and never changes the exit
/// code. The write of the after-run hook keeps no cause, so a hook never prints here.
pub(super) fn report() {
    let Some(cause) = CAUSE.get() else {
        return;
    };
    let db = super::analytics_db_path().unwrap_or_default();
    let today = super::now_unix_secs() / (24 * 60 * 60);
    if is_first_today(&std::env::temp_dir(), &db, today) {
        // A closed stderr is no reason to fail the command.
        let _ = crate::cmd::execution::write_line_to_stderr(&format!(
            "[skim] this run is not in skim stats: {cause} ({}). \
             To stop this message, set SKIM_DISABLE_ANALYTICS=1",
            crate::cmd::display_path(&db)
        ));
    }
}

/// Make the stamp for `db` and `day`. `false` if it was there already.
///
/// `create_new` never follows a link, because other users can write to the temp
/// folder. If the stamp can not be made for another reason, the message shows.
fn is_first_today(temp: &Path, db: &Path, day: i64) -> bool {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(day.to_le_bytes());
    hash.update(db.as_os_str().as_encoded_bytes());
    let name = format!("skim-stats-{:.16}", format!("{:x}", hash.finalize()));
    let stamp = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(temp.join(name));
    !matches!(stamp, Err(error) if error.kind() == ErrorKind::AlreadyExists)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_day_and_each_database_has_its_own_stamp() {
        let temp = tempfile::tempdir().unwrap();
        let (a, b) = (Path::new("/x/a.db"), Path::new("/x/b.db"));
        assert!(is_first_today(temp.path(), a, 1));
        assert!(!is_first_today(temp.path(), a, 1));
        assert!(is_first_today(temp.path(), b, 1));
        assert!(is_first_today(temp.path(), a, 2));
    }
}
