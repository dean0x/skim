//! The policy file that earlier versions wrote for Gemini CLI.
//!
//! skim writes no Gemini policy. The old rules do not have the fields that Gemini
//! CLI requires, so it reports an error for the file at each start.

use std::path::{Path, PathBuf};

use super::sidecar::{SIDECAR_FILENAME, load_sidecar};
use super::{PruneMode, hash_if_bounded};

/// The policy file, relative to the configuration folder.
pub(crate) const GEMINI_POLICY: &str = "policies/skim.toml";

/// Remove the policy file and its record when the file is exactly what skim
/// wrote. Returns the path of the file, or `None` when there is no such file.
///
/// A file that changed, or that has no record, is an error and stays.
pub(crate) fn remove_old_gemini_policy(
    config_dir: &Path,
    mode: PruneMode,
) -> anyhow::Result<Option<PathBuf>> {
    let policy = config_dir.join(GEMINI_POLICY);
    let record = config_dir.join(SIDECAR_FILENAME);
    if !policy.exists() {
        if mode == PruneMode::Apply && record.exists() {
            std::fs::remove_file(&record)?;
        }
        return Ok(None);
    }
    let is_unchanged = load_sidecar(&record).is_ok_and(|recorded| {
        matches!(hash_if_bounded(&policy), Ok(Some(hash)) if hash == recorded.config_hash)
    });
    if !is_unchanged {
        anyhow::bail!(
            "{} is not as skim wrote it; Gemini CLI cannot read its old rules, \
             so delete the file if you do not need it",
            policy.display()
        );
    }
    if mode == PruneMode::Apply {
        std::fs::remove_file(&policy)?;
        std::fs::remove_file(&record)?;
    }
    Ok(Some(policy))
}
