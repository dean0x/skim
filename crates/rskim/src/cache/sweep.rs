//! The age limit and the size limit of the parser cache.
//!
//! A sweep removes cache entries (`<sha256 hex>.json`) that are direct,
//! regular files of the cache folder. Every other name stays, and no link is
//! followed. A lost entry costs one new transform and never changes an answer.
//!
//! A write does not remove the old entry of the same file: that needs an index
//! from a path to its keys.

use std::cmp::Reverse;
use std::fs;
use std::io;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime};

/// An entry goes when its last write is older than this.
const MAX_AGE: Duration = Duration::from_secs(3 * 24 * 60 * 60);
/// The entries use at most this many bytes of disk (500 MB) after a sweep. It
/// is a guard for an extreme day: the age limit is the normal bound.
const MAX_DISK_BYTES: u64 = 500_000_000;
/// The most directory entries that one sweep reads.
const MAX_EXAMINED: usize = 200_000;
/// The most files that one sweep removes.
const MAX_DELETED: usize = 100_000;
/// The least disk that one entry is counted as: one file system block.
const MIN_ENTRY_BYTES: u64 = 4096;

// Each entry counts as MIN_ENTRY_BYTES or more, so at most
// MAX_DISK_BYTES / MIN_ENTRY_BYTES (122,070) examined entries can stay. So a
// sweep of a full window of entries removes 77,930 or more and makes progress.
const _: () = assert!(MAX_DISK_BYTES / MIN_ENTRY_BYTES < MAX_EXAMINED as u64);
const _: () = assert!(MAX_DELETED > 0);

/// The hidden argument that makes skim run one sweep and exit.
pub(crate) const SWEEP_FLAG: &str = "--sweep-cache";

/// The bounds of one sweep.
#[derive(Debug, Clone, Copy)]
struct Limits {
    max_age: Duration,
    max_disk_bytes: u64,
    max_examined: usize,
    max_deleted: usize,
}

const LIMITS: Limits = Limits {
    max_age: MAX_AGE,
    max_disk_bytes: MAX_DISK_BYTES,
    max_examined: MAX_EXAMINED,
    max_deleted: MAX_DELETED,
};

/// The indices of the `(mtime, disk bytes)` entries to remove, oldest first.
///
/// An entry goes when it is older than the age limit, or while all entries that
/// stay use more than the size limit. An mtime after `now` counts as age 0.
fn plan(entries: &[(SystemTime, u64)], now: SystemTime, limits: &Limits) -> Vec<usize> {
    let age = |i: usize| now.duration_since(entries[i].0).unwrap_or_default();
    let mut oldest_first: Vec<usize> = (0..entries.len()).collect();
    oldest_first.sort_by_key(|&i| Reverse(age(i)));
    let mut total = entries
        .iter()
        .fold(0u64, |sum, entry| sum.saturating_add(entry.1));
    let mut going = 0;
    for &i in oldest_first.iter().take(limits.max_deleted) {
        if age(i) <= limits.max_age && total <= limits.max_disk_bytes {
            break;
        }
        total = total.saturating_sub(entries[i].1);
        going += 1;
    }
    oldest_first.truncate(going);
    oldest_first
}

/// The disk that the file of `meta` uses, at least [`MIN_ENTRY_BYTES`].
#[cfg(unix)]
fn disk_bytes(meta: &fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt as _;

    meta.blocks().saturating_mul(512).max(MIN_ENTRY_BYTES)
}

/// The length of the file of `meta` in whole blocks of [`MIN_ENTRY_BYTES`].
#[cfg(not(unix))]
fn disk_bytes(meta: &fs::Metadata) -> u64 {
    meta.len()
        .div_ceil(MIN_ENTRY_BYTES)
        .max(1)
        .saturating_mul(MIN_ENTRY_BYTES)
}

/// Remove the cache entries of `dir` that `limits` do not keep, and return how
/// many went. An entry that cannot be read or removed does not stop the sweep.
fn sweep(dir: &Path, now: SystemTime, limits: &Limits) -> anyhow::Result<usize> {
    let mut names = Vec::new();
    let mut facts = Vec::new();
    for entry in fs::read_dir(dir)?.take(limits.max_examined) {
        let Ok(entry) = entry else { continue };
        let name = entry.file_name();
        // Neither `file_type` nor `metadata` of a directory entry follows a link.
        if !super::is_cache_entry_name(Path::new(&name))
            || !entry.file_type().is_ok_and(|kind| kind.is_file())
        {
            continue;
        }
        let Ok(meta) = entry.metadata() else { continue };
        let Ok(mtime) = meta.modified() else { continue };
        names.push(name);
        facts.push((mtime, disk_bytes(&meta)));
    }

    let mut removed = 0;
    for i in plan(&facts, now, limits) {
        // A file that is already gone, or that stays, does not stop the sweep.
        removed += usize::from(fs::remove_file(dir.join(&names[i])).is_ok());
    }
    Ok(removed)
}

/// The empty file whose mtime is the time of the last sweep claim.
const STAMP_NAME: &str = "cache-sweep.stamp";
/// The least time between two sweeps of one cache folder.
const SWEEP_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);

/// Claim the sweep of `dir`. At most one process gets `true` in each
/// [`SWEEP_INTERVAL`], unless the clock moves back.
///
/// A missing stamp is created and gives `false`, so a new cache folder is not
/// swept before one interval.
fn claim(dir: &Path) -> bool {
    let stamp = dir.join(STAMP_NAME);
    match fs::symlink_metadata(&stamp) {
        Ok(meta) => meta.is_file() && is_due(&meta) && take_stamp(&stamp),
        Err(error) => {
            if error.kind() == io::ErrorKind::NotFound {
                // A stamp that cannot be made means no sweep.
                let _ = create_stamp(&stamp);
            }
            false
        }
    }
}

/// True unless the stamp is younger than [`SWEEP_INTERVAL`]. A time in the
/// future is due: a clock that was wrong must not stop the sweep for ever.
///
/// The clock is read after `meta`, so a claim of another process that `meta`
/// holds is not in the future.
fn is_due(meta: &fs::Metadata) -> bool {
    meta.modified().is_ok_and(|claimed| {
        !SystemTime::now()
            .duration_since(claimed)
            .is_ok_and(|age| age < SWEEP_INTERVAL)
    })
}

fn create_stamp(stamp: &Path) -> io::Result<()> {
    let mut options = fs::File::options();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(stamp).map(drop)
}

/// Set the time of a due stamp to now, under its lock. It follows no link, and
/// a lock that another process holds gives `false`.
fn take_stamp(stamp: &Path) -> bool {
    let Ok(file) = crate::cmd::open_no_follow_to_write(stamp) else {
        return false;
    };
    if file.try_lock().is_err() {
        return false;
    }
    // Another process can claim between the first look and the lock.
    let claimed = file
        .metadata()
        .is_ok_and(|meta| meta.is_file() && is_due(&meta))
        && file.set_modified(SystemTime::now()).is_ok();
    // The close of the file also releases the lock.
    let _ = file.unlock();
    claimed
}

/// Start a sweep of `dir` in a new process if one is due. Call it after a cache
/// write. It does not wait for the sweep.
pub(super) fn start_if_due(dir: &Path) {
    static CHECKED: AtomicBool = AtomicBool::new(false);
    start_if_due_once(&CHECKED, dir);
}

/// [`start_if_due`], at most one time for each `checked`: a run that writes many
/// entries looks at the stamp one time.
fn start_if_due_once(checked: &AtomicBool, dir: &Path) {
    if checked.swap(true, Ordering::Relaxed) || !claim(dir) {
        return;
    }
    if let Err(error) = start_sweeper(dir) {
        crate::debug_log!("[skim] the cache sweep did not start: {error:#}");
    }
}

/// Start skim with [`SWEEP_FLAG`] for `dir`, with no input and no output.
fn start_sweeper(dir: &Path) -> anyhow::Result<()> {
    // The binary itself, not a wrapper link to it.
    let mut command = Command::new(crate::cmd::resolve_skim_binary()?);
    command
        .arg(SWEEP_FLAG)
        .env(super::CACHE_DIR_ENV, dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        // The name selects what skim does, so no file name of the binary can
        // select a wrapped tool. A group of its own keeps a signal for the
        // group of the caller away from the sweep.
        command.arg0("skim").process_group(0);
    }
    command.spawn()?;
    Ok(())
}

/// The end of the file descriptors that [`close_inherited_files`] closes.
#[cfg(unix)]
const INHERITED_FD_END: libc::c_int = 1024;

/// Close each file that this process got from its caller, except the standard
/// three. `skim FILE 3>&1 | cat` gives the pipe on descriptor 3, and the reader
/// would wait for the end of the sweep.
#[cfg(unix)]
fn close_inherited_files() {
    for fd in 3..INHERITED_FD_END {
        // SAFETY: the sweep process calls this before it opens a file or starts
        // a thread, so nothing in it owns a descriptor from 3 up. A number that
        // is not open gives EBADF, which has no effect.
        unsafe { libc::close(fd) };
    }
}

/// Sweep the cache folder of this process. It prints nothing. Call it only in a
/// process that does nothing else: it closes the inherited files.
pub(crate) fn run() {
    #[cfg(unix)]
    close_inherited_files();
    if let Some(dir) = super::cache_root() {
        // Best effort: the next sweep does what this one could not.
        let _ = sweep(&dir, SystemTime::now(), &LIMITS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    const DAY: Duration = Duration::from_secs(24 * 60 * 60);

    fn limits() -> Limits {
        Limits {
            max_age: 3 * DAY,
            max_disk_bytes: 1_000_000,
            max_examined: 100,
            max_deleted: 100,
        }
    }

    fn now() -> SystemTime {
        SystemTime::UNIX_EPOCH + 20_000 * DAY
    }

    /// An entry written `days` before [`now`].
    fn aged(days: u32, bytes: u64) -> (SystemTime, u64) {
        (now() - days * DAY, bytes)
    }

    #[test]
    fn plan_removes_entries_older_than_the_age_limit_oldest_first() {
        let entries = [aged(4, 1), aged(1, 1), aged(9, 1), aged(2, 1)];
        assert_eq!(plan(&entries, now(), &limits()), vec![2, 0]);
    }

    #[test]
    fn plan_removes_the_oldest_until_the_rest_fits_the_size_limit() {
        let entries = [aged(1, 40), aged(2, 40), aged(0, 40)];
        let limits = Limits {
            max_disk_bytes: 50,
            ..limits()
        };
        assert_eq!(plan(&entries, now(), &limits), vec![1, 0]);
    }

    #[test]
    fn plan_applies_the_age_limit_and_the_size_limit_together() {
        let entries = [aged(5, 10), aged(2, 40), aged(1, 40)];
        let limits = Limits {
            max_disk_bytes: 50,
            ..limits()
        };
        assert_eq!(plan(&entries, now(), &limits), vec![0, 1]);
    }

    #[test]
    fn plan_keeps_an_entry_at_exactly_each_limit() {
        let entries = [aged(3, 30), aged(1, 20)];
        let limits = Limits {
            max_disk_bytes: 50,
            ..limits()
        };
        assert_eq!(plan(&entries, now(), &limits), Vec::<usize>::new());
    }

    #[test]
    fn plan_stops_at_the_delete_bound_with_the_oldest() {
        let entries = [aged(5, 1), aged(8, 1), aged(6, 1), aged(7, 1)];
        let limits = Limits {
            max_deleted: 2,
            ..limits()
        };
        assert_eq!(plan(&entries, now(), &limits), vec![1, 3]);
    }

    #[test]
    fn plan_counts_a_future_mtime_as_age_zero() {
        let entries = [(now() + 30 * DAY, 40), aged(1, 40)];
        assert_eq!(plan(&entries, now(), &limits()), Vec::<usize>::new());
        let small = Limits {
            max_disk_bytes: 50,
            ..limits()
        };
        assert_eq!(plan(&entries, now(), &small), vec![1]);
    }

    #[test]
    fn plan_of_no_entries_is_empty() {
        assert_eq!(plan(&[], now(), &limits()), Vec::<usize>::new());
    }

    /// The name of the cache entry number `n`.
    fn entry_name(n: u32) -> String {
        format!("{n:064x}.json")
    }

    fn write_at(path: &Path, mtime: SystemTime) {
        fs::write(path, "{}").unwrap();
        fs::File::options()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(mtime)
            .unwrap();
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn sweep_removes_an_old_entry_and_keeps_a_young_one() {
        let dir = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        write_at(&dir.path().join(entry_name(1)), now - 4 * DAY);
        write_at(&dir.path().join(entry_name(2)), now - 2 * DAY);

        assert_eq!(sweep(dir.path(), now, &LIMITS).unwrap(), 1);

        assert_eq!(names(dir.path()), vec![entry_name(2)]);
        assert_eq!(
            sweep(dir.path(), now, &LIMITS).unwrap(),
            0,
            "a second sweep has nothing to do"
        );
        assert_eq!(names(dir.path()), vec![entry_name(2)]);
    }

    /// Each name here is old, because the sweep runs 10 days from now.
    #[test]
    #[cfg(unix)]
    fn sweep_keeps_every_name_that_is_not_a_regular_cache_entry() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let path = |name: &str| -> PathBuf { dir.path().join(name) };
        let kept_files = [
            "analytics.db".to_string(),
            "notes.json".to_string(),
            "cache-sweep.stamp".to_string(),
            format!("{:064x}.txt", 7),
        ];
        for name in &kept_files {
            fs::write(path(name), "keep").unwrap();
        }
        fs::create_dir(path("tee")).unwrap();
        fs::write(path("tee").join(entry_name(1)), "keep").unwrap();
        fs::create_dir(path(&entry_name(2))).unwrap();
        let target = outside.path().join(entry_name(3));
        fs::write(&target, "keep").unwrap();
        std::os::unix::fs::symlink(&target, path(&entry_name(3))).unwrap();
        fs::write(path(&entry_name(4)), "{}").unwrap();

        let later = SystemTime::now() + 10 * DAY;
        assert_eq!(sweep(dir.path(), later, &LIMITS).unwrap(), 1);

        let mut expected = kept_files.to_vec();
        expected.extend(["tee".to_string(), entry_name(2), entry_name(3)]);
        expected.sort();
        assert_eq!(names(dir.path()), expected);
        assert_eq!(fs::read_to_string(&target).unwrap(), "keep");
        assert_eq!(names(&path("tee")), vec![entry_name(1)]);
    }

    #[test]
    fn sweep_reads_no_more_than_the_examine_bound() {
        let dir = tempfile::tempdir().unwrap();
        for n in 0..5 {
            fs::write(dir.path().join(entry_name(n)), "{}").unwrap();
        }
        let limits = Limits {
            max_examined: 2,
            ..LIMITS
        };

        let later = SystemTime::now() + 10 * DAY;
        assert_eq!(sweep(dir.path(), later, &limits).unwrap(), 2);
        assert_eq!(names(dir.path()).len(), 3);
    }

    /// A small file takes one block, so the size limit counts at least that.
    #[test]
    fn sweep_counts_each_entry_as_a_block_or_more() {
        let dir = tempfile::tempdir().unwrap();
        let now = SystemTime::now();
        write_at(&dir.path().join(entry_name(1)), now - 2 * DAY);
        write_at(&dir.path().join(entry_name(2)), now - DAY);
        let limits = Limits {
            max_disk_bytes: MIN_ENTRY_BYTES,
            ..LIMITS
        };

        assert_eq!(sweep(dir.path(), now, &limits).unwrap(), 1);
        assert_eq!(names(dir.path()), vec![entry_name(2)]);
    }

    fn stamp_of(dir: &Path) -> PathBuf {
        dir.join(STAMP_NAME)
    }

    fn mtime(path: &Path) -> SystemTime {
        fs::metadata(path).unwrap().modified().unwrap()
    }

    #[test]
    fn claim_creates_a_missing_stamp_and_is_not_due() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!claim(dir.path()));
        assert!(stamp_of(dir.path()).is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(stamp_of(dir.path())).unwrap().permissions();
            assert_eq!(mode.mode() & 0o777, 0o600);
        }
        assert!(!claim(dir.path()), "a new stamp is young");
    }

    #[test]
    fn claim_is_not_due_while_the_stamp_is_young() {
        let dir = tempfile::tempdir().unwrap();
        let young = SystemTime::now() - DAY + Duration::from_secs(600);
        write_at(&stamp_of(dir.path()), young);
        let before = mtime(&stamp_of(dir.path()));
        assert!(!claim(dir.path()));
        assert_eq!(mtime(&stamp_of(dir.path())), before);
    }

    #[test]
    fn claim_of_an_old_stamp_succeeds_one_time() {
        let dir = tempfile::tempdir().unwrap();
        let start = SystemTime::now();
        write_at(&stamp_of(dir.path()), start - 2 * DAY);
        assert!(claim(dir.path()));
        assert!(mtime(&stamp_of(dir.path())) > start - DAY);
        assert!(!claim(dir.path()));
    }

    /// A clock that was wrong must not stop the sweep for ever.
    #[test]
    fn claim_of_a_stamp_from_the_future_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        write_at(&stamp_of(dir.path()), SystemTime::now() + 30 * DAY);
        assert!(claim(dir.path()));
        assert!(!claim(dir.path()));
    }

    #[test]
    fn two_claims_at_one_time_give_one_sweep() {
        for round in 0..50 {
            let dir = tempfile::tempdir().unwrap();
            write_at(&stamp_of(dir.path()), SystemTime::now() - 2 * DAY);
            let barrier = std::sync::Barrier::new(2);
            let claimed = std::thread::scope(|scope| {
                let one = || {
                    barrier.wait();
                    claim(dir.path())
                };
                let first = scope.spawn(one);
                let second = scope.spawn(one);
                usize::from(first.join().unwrap()) + usize::from(second.join().unwrap())
            });
            assert_eq!(claimed, 1, "round {round}");
        }
    }

    #[test]
    fn claim_does_nothing_while_another_holds_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        write_at(&stamp_of(dir.path()), SystemTime::now() - 2 * DAY);
        let holder = fs::File::options()
            .write(true)
            .open(stamp_of(dir.path()))
            .unwrap();
        holder.lock().unwrap();
        assert!(!claim(dir.path()));
        holder.unlock().unwrap();
        assert!(claim(dir.path()));
    }

    #[test]
    #[cfg(unix)]
    fn claim_refuses_a_stamp_that_is_a_link() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        write_at(&target, SystemTime::now() - 2 * DAY);
        let before = mtime(&target);
        std::os::unix::fs::symlink(&target, stamp_of(dir.path())).unwrap();

        assert!(!claim(dir.path()));
        // A link that takes the place of the stamp after the first look.
        assert!(!take_stamp(&stamp_of(dir.path())));

        assert_eq!(mtime(&target), before);
        assert_eq!(fs::read_to_string(&target).unwrap(), "{}");
    }

    #[test]
    fn one_process_looks_at_the_stamp_one_time() {
        let dir = tempfile::tempdir().unwrap();
        let checked = AtomicBool::new(false);
        start_if_due_once(&checked, dir.path());
        assert!(stamp_of(dir.path()).is_file(), "the first write looks");
        fs::remove_file(stamp_of(dir.path())).unwrap();
        start_if_due_once(&checked, dir.path());
        assert!(!stamp_of(dir.path()).exists(), "a later write does not");
    }
}
