//! Quiet file admission for the discover scan.

use std::fs::{self, File};
use std::io::{BufReader, Read, Take};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::{AgentKind, TimeFilter, ToolInvocation};
use crate::cmd::safe_fs::{self, OpenFailure, ReadFailure};

#[allow(dead_code)] // consumed in phase 1
pub(in crate::cmd) const MAX_LINE_BYTES: usize = 16 * 1024 * 1024;
#[allow(dead_code)] // consumed in phase 1
pub(in crate::cmd) const DISCOVER_MAX_SESSION_BYTES: u64 = 1024 * 1024 * 1024;
#[allow(dead_code)] // consumed in phase 1
pub(in crate::cmd) const MAX_PENDING_PER_FILE: usize = 100_000;
const MAX_WALK_ENTRIES: usize = 100_000;
const MAX_NESTED_DEPTH: usize = 3;

#[allow(dead_code)] // consumed in phase 4
pub(in crate::cmd) enum SessionSource {
    ClaudeFiles(SessionLayout),
    TextFiles {
        agent: AgentKind,
        layout: SessionLayout,
        cap: u64,
        parse: fn(&str, &str) -> anyhow::Result<Vec<ToolInvocation>>,
    },
    CursorDb {
        path: PathBuf,
    },
}

#[allow(dead_code)] // consumed in phase 4
pub(in crate::cmd) struct SessionLayout {
    pub(crate) root: PathBuf,
    pub(crate) file_depth: usize,
    pub(crate) name_prefix: Option<&'static str>,
    pub(crate) count_nested: bool,
}

#[derive(Default)]
#[allow(dead_code)] // consumed in phase 6
pub(in crate::cmd) struct SessionList {
    pub(crate) canonical_root: Option<PathBuf>,
    pub(crate) files: Vec<ScanFile>,
    pub(crate) skipped: usize,
    pub(crate) nested_not_read: usize,
    pub(crate) entries_capped: bool,
}

#[allow(dead_code)] // consumed in phase 6
pub(in crate::cmd) struct ScanFile {
    pub(crate) path: PathBuf,
    pub(crate) modified: SystemTime,
    pub(crate) size: u64,
    pub(crate) session_id: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[allow(dead_code)] // consumed in phase 3
pub(in crate::cmd) enum SkipReason {
    Metadata,
    Open,
    NotRegular,
    OutsideRoot,
    OverCap,
    NotUtf8,
    Provider,
}

fn contained_path(path: &Path, canonical_root: &Path) -> Result<PathBuf, SkipReason> {
    let parent = path.parent().ok_or(SkipReason::Metadata)?;
    let parent = parent.canonicalize().map_err(|_| SkipReason::Metadata)?;
    if !parent.starts_with(canonical_root) {
        return Err(SkipReason::OutsideRoot);
    }
    Ok(parent.join(path.file_name().ok_or(SkipReason::Metadata)?))
}

/// Check the parent before the open, then check the open handle before any read.
#[allow(dead_code)] // consumed in phase 6
pub(in crate::cmd) fn open_session_file(
    path: &Path,
    canonical_root: &Path,
    cap: u64,
) -> Result<(File, u64), SkipReason> {
    let path = contained_path(path, canonical_root)?;
    let file = safe_fs::open_no_follow(&path).map_err(|error| match error {
        OpenFailure::Symlink => SkipReason::NotRegular,
        _ => SkipReason::Open,
    })?;
    let meta = file.metadata().map_err(|_| SkipReason::Metadata)?;
    if !meta.is_file() {
        return Err(SkipReason::NotRegular);
    }
    if meta.len() > cap {
        return Err(SkipReason::OverCap);
    }
    Ok((file, meta.len()))
}

/// Limit the stream to the bytes present at open, even if the file grows.
#[allow(dead_code)] // consumed in phase 6
pub(in crate::cmd) fn session_reader(file: File, size_at_open: u64) -> BufReader<Take<File>> {
    BufReader::new(file.take(size_at_open))
}

#[allow(dead_code)] // consumed in phase 6
pub(in crate::cmd) fn read_session_text(
    path: &Path,
    canonical_root: &Path,
    cap: u64,
) -> Result<String, SkipReason> {
    let path = contained_path(path, canonical_root)?;
    safe_fs::read_regular_bounded(&path, cap)
        .and_then(safe_fs::BoundedFile::into_text)
        .map(|(text, _)| text)
        .map_err(|error| match error {
            ReadFailure::Symlink | ReadFailure::Folder | ReadFailure::NotRegular => {
                SkipReason::NotRegular
            }
            ReadFailure::TooLarge => SkipReason::OverCap,
            ReadFailure::NotUtf8 => SkipReason::NotUtf8,
            ReadFailure::Inspect(_) => SkipReason::Metadata,
            ReadFailure::Missing | ReadFailure::Open(_) | ReadFailure::Read(_) => SkipReason::Open,
        })
}

#[allow(dead_code)] // consumed in phase 6
pub(in crate::cmd) fn list_files(layout: &SessionLayout, filter: &TimeFilter) -> SessionList {
    list_files_with_cap(layout, filter, MAX_WALK_ENTRIES)
}

fn list_files_with_cap(layout: &SessionLayout, filter: &TimeFilter, cap: usize) -> SessionList {
    let Ok(root) = layout.root.canonicalize() else {
        return SessionList {
            skipped: 1,
            ..SessionList::default()
        };
    };
    let mut walk = Walk {
        layout,
        filter,
        remaining: cap,
        list: SessionList::default(),
    };
    walk.directory(&root, 1);
    walk.list.files.sort_unstable_by(|a, b| {
        b.modified
            .cmp(&a.modified)
            .then_with(|| a.path.cmp(&b.path))
    });
    if filter.latest_only {
        walk.list.files.truncate(1);
    }
    walk.list.canonical_root = Some(root);
    walk.list
}

struct Walk<'a> {
    layout: &'a SessionLayout,
    filter: &'a TimeFilter,
    remaining: usize,
    list: SessionList,
}

impl Walk<'_> {
    fn directory(&mut self, path: &Path, depth: usize) {
        // The root is canonical. Reject a folder that changed to a link after
        // the entry type check. All paths below it must also be canonical.
        if path.canonicalize().as_deref().ok() != Some(path) {
            self.list.skipped += 1;
            return;
        }
        let Ok(entries) = fs::read_dir(path) else {
            self.list.skipped += 1;
            return;
        };
        for entry in entries {
            if self.remaining == 0 {
                self.list.entries_capped = true;
                return;
            }
            self.remaining -= 1;
            let Ok(entry) = entry else {
                self.list.skipped += 1;
                continue;
            };
            self.entry(&entry, depth);
            if self.list.entries_capped {
                return;
            }
        }
    }

    fn entry(&mut self, entry: &fs::DirEntry, depth: usize) {
        let Ok(kind) = entry.file_type() else {
            self.list.skipped += 1;
            return;
        };
        if kind.is_symlink() {
            self.list.skipped += 1;
            return;
        }
        if kind.is_dir() {
            // The session folder sits beside its .jsonl file. Only its
            // descendants count toward the nested depth.
            let max_depth = self
                .layout
                .file_depth
                .saturating_add(if self.layout.count_nested {
                    MAX_NESTED_DEPTH
                } else {
                    0
                });
            if depth < max_depth {
                self.directory(&entry.path(), depth + 1);
            }
            return;
        }
        let path = entry.path();
        if path.extension().is_none_or(|ext| ext != "jsonl") {
            return;
        }
        match depth.cmp(&self.layout.file_depth) {
            std::cmp::Ordering::Less => {}
            std::cmp::Ordering::Greater if kind.is_file() => self.list.nested_not_read += 1,
            std::cmp::Ordering::Greater => {}
            std::cmp::Ordering::Equal => self.session(entry, path),
        }
    }

    fn session(&mut self, entry: &fs::DirEntry, path: PathBuf) {
        if let Some(prefix) = self.layout.name_prefix
            && !entry
                .file_name()
                .as_encoded_bytes()
                .starts_with(prefix.as_bytes())
        {
            return;
        }
        // This metadata supplies the sort key and size estimate. It does not
        // admit the path for reading; the open checks the file handle again.
        let Ok((modified, size)) = entry
            .metadata()
            .and_then(|meta| Ok((meta.modified()?, meta.len())))
        else {
            self.list.skipped += 1;
            return;
        };
        if self.filter.since.is_some_and(|since| modified < since) {
            return;
        }
        let session_id = session_id(&path);
        self.list.files.push(ScanFile {
            path,
            modified,
            size,
            session_id,
        });
    }
}

fn session_id(path: &Path) -> Option<String> {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .map(str::to_owned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::io::Write as _;
    use std::time::{Duration, UNIX_EPOCH};

    fn layout(root: &Path) -> SessionLayout {
        SessionLayout {
            root: root.to_path_buf(),
            file_depth: 1,
            name_prefix: None,
            count_nested: true,
        }
    }

    const ALL: TimeFilter = TimeFilter {
        since: None,
        latest_only: false,
    };

    #[cfg(unix)]
    #[test]
    fn open_refuses_a_named_pipe_without_waiting() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let pipe = root.join("session.jsonl");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&pipe)
                .status()
                .unwrap()
                .success()
        );
        let (send, receive) = std::sync::mpsc::channel();
        std::thread::spawn(move || send.send(open_session_file(&pipe, &root, 10)).ok());
        assert!(matches!(
            receive.recv_timeout(Duration::from_secs(5)),
            Ok(Err(SkipReason::NotRegular))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn open_refuses_a_link_at_the_last_component() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let target = root.join("target");
        let link = root.join("session.jsonl");
        fs::write(&target, b"data").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(matches!(
            open_session_file(&link, &root, 10),
            Err(SkipReason::NotRegular)
        ));
    }

    #[test]
    fn open_refuses_a_file_whose_parent_is_outside_the_root() {
        let inside = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let file = outside.path().join("session.jsonl");
        fs::write(&file, b"data").unwrap();
        let root = inside.path().canonicalize().unwrap();
        assert!(matches!(
            open_session_file(&file, &root, 10),
            Err(SkipReason::OutsideRoot)
        ));
        assert_eq!(
            read_session_text(&file, &root, 10),
            Err(SkipReason::OutsideRoot)
        );
    }

    #[test]
    fn read_stops_at_the_size_at_open_when_the_file_grows() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let path = root.join("session.jsonl");
        fs::write(&path, b"first\n").unwrap();
        let (file, size) = open_session_file(&path, &root, 100).unwrap();
        File::options()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"second\n")
            .unwrap();
        let mut text = String::new();
        session_reader(file, size)
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "first\n");
    }

    #[test]
    fn text_read_rejects_invalid_utf8_and_both_readers_apply_the_cap() {
        let root = tempfile::tempdir().unwrap();
        let root = root.path().canonicalize().unwrap();
        let path = root.join("session.jsonl");
        fs::write(&path, [0xff; 2]).unwrap();
        assert_eq!(read_session_text(&path, &root, 2), Err(SkipReason::NotUtf8));
        assert_eq!(read_session_text(&path, &root, 1), Err(SkipReason::OverCap));
        assert!(matches!(
            open_session_file(&path, &root, 1),
            Err(SkipReason::OverCap)
        ));
    }

    #[test]
    fn walk_skips_a_root_that_does_not_canonicalize() {
        let root = tempfile::tempdir().unwrap();
        let found = list_files(&layout(&root.path().join("missing")), &ALL);
        assert!(found.canonical_root.is_none());
        assert_eq!(found.skipped, 1);
    }

    #[test]
    fn walk_counts_nested_files_without_opening_them() {
        let root = tempfile::tempdir().unwrap();
        let nested = root.path().join("session/subagents/extra");
        fs::create_dir_all(nested.join("too-deep")).unwrap();
        fs::write(root.path().join("session.jsonl"), b"").unwrap();
        fs::write(nested.join("nested.jsonl"), [0xff]).unwrap();
        fs::write(nested.join("too-deep/deep.jsonl"), b"").unwrap();
        let found = list_files(&layout(root.path()), &ALL);
        assert_eq!(found.files.len(), 1);
        assert_eq!(found.nested_not_read, 1);
        assert_eq!(found.skipped, 0);
    }

    #[cfg(unix)]
    #[test]
    fn walk_follows_no_link_and_stops_at_the_entry_cap() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        fs::write(outside.path().join("nested.jsonl"), b"").unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("linked")).unwrap();
        let layout = layout(root.path());
        let found = list_files(&layout, &ALL);
        assert_eq!((found.skipped, found.nested_not_read), (1, 0));
        fs::write(root.path().join("extra.jsonl"), b"").unwrap();
        assert!(list_files_with_cap(&layout, &ALL, 1).entries_capped);
    }

    #[test]
    fn walk_orders_by_newest_mtime_then_path() {
        let root = tempfile::tempdir().unwrap();
        for (name, seconds) in [("old", 1), ("z", 2), ("a", 2)] {
            let file = File::create(root.path().join(format!("{name}.jsonl"))).unwrap();
            file.set_modified(UNIX_EPOCH + Duration::from_secs(seconds))
                .unwrap();
        }
        let found = list_files(&layout(root.path()), &ALL);
        let ids: Vec<_> = found
            .files
            .iter()
            .map(|file| file.session_id.as_deref().unwrap())
            .collect();
        assert_eq!(ids, ["a", "z", "old"]);
    }

    #[cfg(unix)]
    #[test]
    fn walk_gives_no_session_id_for_a_non_utf8_stem() {
        use std::os::unix::ffi::OsStrExt as _;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join(std::ffi::OsStr::from_bytes(b"\xff.jsonl"));
        match fs::write(&path, b"") {
            // Some volumes require UTF-8 names. Check the same stem rule
            // with an in-memory path on those volumes.
            Err(error) if error.raw_os_error() == Some(libc::EILSEQ) => {
                assert_eq!(session_id(&path), None);
                return;
            }
            outcome => outcome.unwrap(),
        }
        let found = list_files(&layout(root.path()), &ALL);
        assert_eq!(found.files.len(), 1);
        assert!(found.files[0].session_id.is_none());
    }
}
