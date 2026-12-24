//! Remove recorded skim entries from the Copilot permission file.

use std::path::{Path, PathBuf};

use serde_json::Value;

use super::sidecar::{PermissionSidecar, SIDECAR_FILENAME};
use super::{PruneMode, remove_entries};
use crate::cmd::init::{MAX_SETTINGS_SIZE, atomic_write_settings, backup_config_file};
use crate::cmd::safe_fs::{ReadFailure, read_regular_bounded};

pub(crate) const CONFIG_FILENAME: &str = "permissions-config.json";
pub(crate) const BACKUP_FILENAME: &str = "permissions-config.json.bak";

/// One record can name entries in more than one project. Remove only those
/// entries, and keep the record until the config update succeeds.
/// Return the entries and checked path, or `None` if there is no record.
pub(crate) fn remove_old_copilot_permissions(
    config_dir: &Path,
    mode: PruneMode,
    checked_config: impl Fn() -> anyhow::Result<PathBuf>,
) -> anyhow::Result<Option<(PathBuf, Vec<String>)>> {
    let sidecar = config_dir.join(SIDECAR_FILENAME);
    let Some(text) = read_text(&sidecar)? else {
        return Ok(None);
    };
    let record: PermissionSidecar = serde_json::from_str(&text)?;
    anyhow::ensure!(
        record.version == 1 && record.tier == "seed",
        "unsupported permission record"
    );
    let path = checked_config()?;
    // A link to an absent file is not an absent config. Keep the record so
    // that the next run can finish after the user repairs the link.
    if config_dir.join(CONFIG_FILENAME).is_symlink() {
        anyhow::ensure!(path.is_file(), "could not read the linked permission file");
        anyhow::ensure!(
            path.canonicalize()? != sidecar.canonicalize()?,
            "the permission file points to its record"
        );
    }
    let mut removed = Vec::new();
    if let Some(text) = read_text(&path)? {
        let mut projects: serde_json::Map<String, Value> = serde_json::from_str(&text)?;
        for allow in projects
            .values_mut()
            .filter_map(|project| project.get_mut("allow"))
        {
            let entries = allow
                .as_array_mut()
                .ok_or_else(|| anyhow::anyhow!("the allow list is not an array"))?;
            removed.extend(remove_entries(entries, &record.entries));
        }
        if mode == PruneMode::Apply && !removed.is_empty() {
            anyhow::ensure!(checked_config()? == path, "permission file path changed");
            backup_config_file(&path, &config_dir.join(BACKUP_FILENAME))?;
            anyhow::ensure!(checked_config()? == path, "permission file path changed");
            atomic_write_settings(&Value::Object(projects), &path)?;
        }
    }
    if mode == PruneMode::Apply {
        anyhow::ensure!(checked_config()? == path, "permission file path changed");
        std::fs::remove_file(sidecar)?;
    }
    removed.sort();
    removed.dedup();
    Ok(Some((path, removed)))
}

fn read_text(path: &Path) -> anyhow::Result<Option<String>> {
    match read_regular_bounded(path, MAX_SETTINGS_SIZE) {
        Ok(file) => file
            .into_text()
            .map(|(text, _)| Some(text))
            .map_err(|_| anyhow::anyhow!("file is not UTF-8")),
        Err(ReadFailure::Missing) => Ok(None),
        Err(_) => anyhow::bail!("could not read a regular file"),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::cell::Cell;
    use std::fs;

    use super::*;

    /// The path can change before each of the three writes. Then that write and
    /// the later ones do not happen, and the record stays for the next run.
    #[test]
    fn a_config_path_that_changes_before_a_write_stops_the_cleanup() {
        const CONFIG: &str = r#"{"/p":{"allow":["Bash(skim df:*)"]}}"#;
        const RECORD: &str = r#"{"version":1,"tier":"seed","entries":["Bash(skim df:*)"],"source_mirrors":{},"config_hash":""}"#;
        // The check that gives the other path, and the writes that come before it.
        for (changed_check, has_backup, is_edited) in
            [(2, false, false), (3, true, false), (4, true, true)]
        {
            let dir = tempfile::tempdir().unwrap();
            let path = |name: &str| dir.path().join(name);
            let (first, second) = (path(CONFIG_FILENAME), path("second.json"));
            fs::write(&first, CONFIG).unwrap();
            fs::write(&second, CONFIG).unwrap();
            fs::write(path(SIDECAR_FILENAME), RECORD).unwrap();

            let checks = Cell::new(0);
            let error = remove_old_copilot_permissions(dir.path(), PruneMode::Apply, || {
                checks.set(checks.get() + 1);
                Ok(if checks.get() < changed_check {
                    first.clone()
                } else {
                    second.clone()
                })
            })
            .unwrap_err();

            assert_eq!(error.to_string(), "permission file path changed");
            assert_eq!(
                checks.get(),
                changed_check,
                "no step after the failed check"
            );
            let read = |file: &Path| fs::read_to_string(file).unwrap();
            assert_eq!(read(&second), CONFIG, "check {changed_check}");
            assert_eq!(read(&first) != CONFIG, is_edited, "check {changed_check}");
            assert_eq!(
                path(BACKUP_FILENAME).exists(),
                has_backup,
                "check {changed_check}"
            );
            assert_eq!(
                read(&path(SIDECAR_FILENAME)),
                RECORD,
                "check {changed_check}"
            );
        }
    }
}
