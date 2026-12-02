//! Bounded filesystem snapshots. Never change modes through a symbolic link.

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, Metadata, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

const MAX_ENTRIES: usize = 65_536;
const MAX_DEPTH: usize = 48;
const MAX_PATH_BYTES: usize = 1024;
const MAX_JOURNAL_BYTES: usize = 16 * 1024 * 1024;
const MAX_CONTROL_BYTES: usize = 1024 * 1024;
const MODE_BITS: u32 = 0o7777;
const WRITE_BITS: u32 = 0o222;
const RESTORE_ERROR: &str = "clone modes not restored";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Journal {
    root_identity: RootIdentity,
    entries: Vec<Entry>,
    pub(super) digests: ControlDigests,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RootIdentity {
    dev: u64,
    ino: u64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    path: PathBuf,
    mode: u32,
    kind: Kind,
    dev: u64,
    ino: u64,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
enum Kind {
    File,
    Dir,
    Link,
}

impl Entry {
    fn new(path: PathBuf, meta: &Metadata) -> Result<Self> {
        let kind = if meta.is_symlink() {
            Kind::Link
        } else if meta.is_dir() {
            Kind::Dir
        } else if meta.is_file() && meta.nlink() == 1 {
            Kind::File
        } else {
            bail!("unsupported clone entry");
        };
        Ok(Self {
            path,
            kind,
            mode: meta.mode() & MODE_BITS,
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }

    fn set_mode(&self, root: &Path, mode: u32) -> Result<()> {
        if self.kind == Kind::Link {
            return Ok(());
        }
        let path = root.join(&self.path);
        ensure!(path.canonicalize()? == path, RESTORE_ERROR);
        let meta = path.symlink_metadata()?;
        ensure!(self.matches(&meta), RESTORE_ERROR);
        if meta.mode() & MODE_BITS != mode {
            let file = File::open(path)?;
            // Change only the recorded inode. A replacement must not receive chmod.
            ensure!(self.matches(&file.metadata()?), RESTORE_ERROR);
            file.set_permissions(Permissions::from_mode(mode))?;
        }
        Ok(())
    }

    fn matches(&self, meta: &Metadata) -> bool {
        self.dev == meta.dev()
            && self.ino == meta.ino()
            && match self.kind {
                Kind::Dir => meta.is_dir(),
                Kind::File => meta.is_file() && meta.nlink() == 1,
                Kind::Link => false,
            }
    }
}

impl Journal {
    pub(super) fn capture(root: &Path) -> Result<Self> {
        let entries = snapshot(root)?;
        let entry = entries
            .first()
            .filter(|entry| entry.path.as_os_str().is_empty() && entry.kind == Kind::Dir)
            .ok_or_else(|| anyhow::anyhow!("invalid clone root"))?;
        let root_identity = RootIdentity {
            dev: entry.dev,
            ino: entry.ino,
        };
        let digests = ControlDigests::capture(root)?;
        Ok(Self {
            root_identity,
            entries,
            digests,
        })
    }

    pub(super) fn write(&self, path: &Path) -> Result<()> {
        let bytes = serde_json::to_vec(self)?;
        ensure!(
            bytes.len() <= MAX_JOURNAL_BYTES,
            "mode journal exceeds limit"
        );
        write_synced_journal(path, |file| file.write_all(&bytes))
            .with_context(|| format!("cannot publish mode journal {}", path.display()))
    }

    pub(super) fn read(path: &Path) -> Result<Self> {
        let invalid = || anyhow::anyhow!("mode journal invalid");
        let bytes = read_regular(path, MAX_JOURNAL_BYTES).map_err(|_| invalid())?;
        let journal: Self = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        ensure!(
            journal.entries.len() <= MAX_ENTRIES
                && journal.entries.first().is_some_and(
                    |entry| entry.path.as_os_str().is_empty() && entry.kind == Kind::Dir
                ),
            "mode journal invalid"
        );
        let mut last: Option<&Path> = None;
        for entry in &journal.entries {
            ensure!(
                valid_path(&entry.path)
                    && entry.mode <= MODE_BITS
                    && last.is_none_or(|p| p < entry.path.as_path()),
                "mode journal invalid"
            );
            last = Some(&entry.path);
        }
        Ok(journal)
    }

    pub(super) fn make_read_only(&self, root: &Path) -> Result<()> {
        for entry in self.entries.iter().rev() {
            entry
                .set_mode(root, entry.mode & !WRITE_BITS)
                .map_err(|_| anyhow::anyhow!("clone modes not protected"))?;
        }
        Ok(())
    }

    pub(super) fn restore(&self, root: &Path) -> Result<()> {
        ensure!(
            root.symlink_metadata().is_ok_and(|meta| {
                meta.is_dir()
                    && meta.dev() == self.root_identity.dev
                    && meta.ino() == self.root_identity.ino
            }),
            "mode journal root changed"
        );
        let mut ok = true;
        for entry in &self.entries {
            ok &= entry.set_mode(root, entry.mode).is_ok();
        }
        ensure!(ok, RESTORE_ERROR);
        Ok(())
    }
}

/// Publish only a complete journal. Keep any journal from a prior run.
fn write_synced_journal(
    path: &Path,
    write: impl FnOnce(&mut File) -> io::Result<()>,
) -> Result<()> {
    let parent = path.parent().context("missing mode journal parent")?;
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    write(temp.as_file_mut())?;
    temp.as_file().sync_all()?;
    temp.persist_noclobber(path)?;
    Ok(())
}

fn valid_path(path: &Path) -> bool {
    let bytes = path.as_os_str().as_encoded_bytes();
    bytes.len() <= MAX_PATH_BYTES
        && (bytes.is_empty()
            || !bytes
                .split(|&b| b == b'/')
                .any(|p| matches!(p, b"" | b"." | b"..")))
        && path.components().take(MAX_DEPTH + 1).count() <= MAX_DEPTH
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

fn snapshot(root: &Path) -> Result<Vec<Entry>> {
    let mut entries = vec![Entry::new(PathBuf::new(), &root.symlink_metadata()?)?];
    for index in 0..MAX_ENTRIES {
        let Some(entry) = entries.get(index) else {
            break;
        };
        if entry.kind != Kind::Dir {
            continue;
        }
        let base = entry.path.clone();
        for child in fs::read_dir(root.join(&base))?.take(MAX_ENTRIES) {
            ensure!(
                entries.len() < MAX_ENTRIES,
                "clone tree exceeds entry limit"
            );
            let child = child?;
            let path = base.join(child.file_name());
            ensure!(valid_path(&path), "clone entry path exceeds bounds");
            entries.push(Entry::new(path, &child.path().symlink_metadata()?)?);
        }
    }
    entries.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    Ok(entries)
}

pub(super) fn read_regular(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let meta = path.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.nlink() == 1,
        "expected a regular control file"
    );
    let file = File::open(path)?;
    let opened = file.metadata()?;
    ensure!(
        opened.is_file()
            && opened.nlink() == 1
            && opened.dev() == meta.dev()
            && opened.ino() == meta.ino(),
        "control file replaced"
    );
    ensure!(opened.len() <= limit as u64, "control file exceeds limit");
    let mut bytes = Vec::with_capacity(opened.len() as usize);
    file.take(limit as u64 + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= limit, "control file exceeds limit");
    Ok(bytes)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ControlDigests {
    config: [u8; 32],
    hooks: [u8; 32],
    info: [u8; 32],
}

impl ControlDigests {
    fn capture(root: &Path) -> Result<Self> {
        let dot_git = root.join(".git");
        Ok(Self {
            config: config_digest(&dot_git)?,
            hooks: directory_digest(&dot_git.join("hooks"), true)?,
            info: directory_digest(&dot_git.join("info"), false)?,
        })
    }

    pub(super) fn check_hooks(path: &Path) -> Result<()> {
        directory_digest(path, true).map(|_| ())
    }

    pub(super) fn compare(&self, root: &Path) -> Result<()> {
        let dot_git = root.join(".git");
        ensure!(
            config_digest(&dot_git).is_ok_and(|digest| digest == self.config),
            "repository config changed"
        );
        ensure!(
            directory_digest(&dot_git.join("hooks"), true).is_ok_and(|digest| digest == self.hooks),
            "hooks changed"
        );
        ensure!(
            directory_digest(&dot_git.join("info"), false).is_ok_and(|digest| digest == self.info),
            "info changed"
        );
        Ok(())
    }
}

fn config_digest(dot_git: &Path) -> Result<[u8; 32]> {
    Ok(Sha256::digest(read_regular(&dot_git.join("config"), super::CONFIG_LIMIT)?).into())
}

fn directory_digest(path: &Path, samples_only: bool) -> Result<[u8; 32]> {
    let mut hash = Sha256::new();
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(hash.finalize().into()),
        Ok(meta) => ensure!(meta.is_dir(), "expected a control directory"),
        Err(e) => return Err(e.into()),
    }
    let mut remaining = MAX_CONTROL_BYTES;
    for entry in snapshot(path)? {
        let name = entry.path.as_os_str().as_encoded_bytes();
        if !name.is_empty() && samples_only {
            ensure!(
                entry.kind == Kind::File
                    && entry.path.extension().is_some_and(|ext| ext == "sample"),
                "expected a sample hook"
            );
        }
        let kind = match entry.kind {
            Kind::Dir => b'D',
            Kind::File => b'F',
            Kind::Link => bail!("symbolic link in control directory"),
        };
        hash.update([kind]);
        hash.update((name.len() as u64).to_be_bytes());
        hash.update(name);
        if entry.kind == Kind::File {
            let bytes = read_regular(&path.join(entry.path), remaining)?;
            remaining -= bytes.len();
            hash.update((bytes.len() as u64).to_be_bytes());
            hash.update(bytes);
        }
    }
    Ok(hash.finalize().into())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn failed_journal_write_leaves_no_final_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("modes");

        let result = write_synced_journal(&path, |file| {
            file.write_all(b"partial journal")?;
            Err(std::io::Error::other("write stopped"))
        });

        assert_eq!(result.unwrap_err().to_string(), "write stopped");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn journal_read_rejects_invalid_entries() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("clone");
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join(".git/config"), b"config").unwrap();
        let path = dir.path().join("modes");
        let journal = Journal::capture(&root).unwrap();
        journal.write(&path).unwrap();
        assert!(Journal::read(&path).is_ok());
        let baseline = fs::read(&path).unwrap();
        let mut accepted = Vec::new();

        for case in ["parent path", "absolute path", "order", "mode"] {
            let mut journal: Journal = serde_json::from_slice(&baseline).unwrap();
            match case {
                "parent path" => journal.entries[1].path = "../outside".into(),
                "absolute path" => journal.entries[1].path = "/absolute".into(),
                "order" => journal.entries.swap(1, 2),
                "mode" => journal.entries[1].mode = MODE_BITS + 1,
                _ => unreachable!(),
            }
            fs::write(&path, serde_json::to_vec(&journal).unwrap()).unwrap();
            if Journal::read(&path).is_ok() {
                accepted.push(case);
            }
        }

        assert!(
            accepted.is_empty(),
            "accepted invalid entries: {accepted:?}"
        );
    }
}
