//! Clone ownership and the order of checks around the arm phase.
mod tree;

use super::RivalSandbox;
use crate::scoreboard::corpus::{CorpusSource, CorpusSpec, materialize_verified};
use anyhow::{Context, Result, bail, ensure};
use rskim_research::clone::{
    PinnedCloneState, create_pinned_history_clone_with, output_with_timeout_capped,
    verify_pinned_clone_with,
};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tree::{ControlDigests, Journal, read_regular};

pub const DEFAULT_CORPUS_DIR: &str = ".bench-corpus/rivals";
const BAD_CONFIG: &str = "repository config not fresh";
const BAD_HOOKS: &str = "hook present";
const CONFIG_LIMIT: usize = 64 * 1024;

/// Holds the corpus lock and original modes until the caller finishes or drops it.
/// Call `finish` even on arm errors; Drop restores modes but leaves the journal
/// because it cannot report failed integrity checks.
pub struct CloneGuard<'a> {
    root: PathBuf,
    journal_path: PathBuf,
    journal: Journal,
    spec: &'a CorpusSpec,
    sandbox: &'a RivalSandbox,
    restored: bool,
    _lock: CorpusLock,
}

impl<'a> CloneGuard<'a> {
    pub fn enter(
        corpus_dir: &Path,
        spec: &'a CorpusSpec,
        sandbox: &'a RivalSandbox,
    ) -> Result<Self> {
        let (guard, ()) = Self::enter_after(corpus_dir, spec, sandbox, |_| Ok(()))?;
        Ok(guard)
    }

    /// Check the verified clone under the corpus lock before changing any modes.
    pub(in crate::rivals) fn enter_after<T>(
        corpus_dir: &Path,
        spec: &'a CorpusSpec,
        sandbox: &'a RivalSandbox,
        check: impl FnOnce(&Path) -> Result<T>,
    ) -> Result<(Self, T)> {
        ensure!(
            !spec.name.is_empty()
                && spec.name.len() <= 100
                && spec
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
            "invalid corpus name"
        );
        fs::create_dir_all(corpus_dir)?;
        let parent = corpus_dir.canonicalize()?;
        let root = parent.join(&spec.name);
        ensure!(
            !sandbox.root().starts_with(&root),
            "sandbox must be outside the clone"
        );
        let sidecar = |suffix: &str| parent.join(format!("{}.{suffix}", spec.name));
        let lock = open_corpus_lock(&sidecar("rivals-lock"), || {})?;
        let ownership_path = sidecar("rivals-owner");
        let journal_path = sidecar("rivals-modes");
        recover(&root, &journal_path, |journal| {
            check_post_arm(&root, journal, spec, sandbox)
        })?;
        let owned = is_owned(&root, &ownership_path)?;

        let source = RivalSource {
            root: &root,
            owner: &ownership_path,
            owned,
            sandbox,
        };
        let root = materialize_verified(&source, spec)?;
        let checked = check(&root)?;
        let guard = Self::protect(root, journal_path, spec, sandbox, lock)?;
        Ok((guard, checked))
    }

    fn protect(
        root: PathBuf,
        journal_path: PathBuf,
        spec: &'a CorpusSpec,
        sandbox: &'a RivalSandbox,
        lock: CorpusLock,
    ) -> Result<Self> {
        let journal = Journal::capture(&root)?;
        journal.write(&journal_path)?;
        let guard = Self {
            root,
            journal_path,
            journal,
            spec,
            sandbox,
            restored: false,
            _lock: lock,
        };
        guard.journal.make_read_only(&guard.root)?;
        Ok(guard)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn finish(mut self) -> Result<()> {
        self.journal
            .restore(&self.root)
            .with_context(|| recovery_help(&self.root, &self.journal_path))?;
        self.restored = true;
        check_post_arm(&self.root, &self.journal, self.spec, self.sandbox)?;
        remove_journal(&self.journal_path)
    }
}

impl Drop for CloneGuard<'_> {
    fn drop(&mut self) {
        if !self.restored {
            // Retain the journal whether or not this best-effort restore works.
            let _restore = self.journal.restore(&self.root);
        }
    }
}

/// Release the lock at scope exit even if a forked child still holds the
/// open file description before exec. Closing our descriptor alone cannot
/// release it in that window.
struct CorpusLock(File);

impl Drop for CorpusLock {
    fn drop(&mut self) {
        if let Err(error) = self.0.unlock() {
            let _report = writeln!(
                std::io::stderr(),
                "rivals: cannot release corpus lock: {error}"
            );
        }
    }
}

fn open_corpus_lock(path: &Path, before_open: impl FnOnce()) -> Result<CorpusLock> {
    let checked = match fs::symlink_metadata(path) {
        Ok(meta) => {
            ensure!(meta.is_file() && meta.nlink() == 1, "invalid corpus lock");
            Some(meta)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e.into()),
    };
    before_open();
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(checked.is_none())
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .context("cannot open corpus lock")?;
    let opened = lock.metadata()?;
    let named = path.symlink_metadata()?;
    let same_file = |meta: &fs::Metadata| {
        meta.is_file()
            && meta.nlink() == 1
            && meta.dev() == opened.dev()
            && meta.ino() == opened.ino()
    };
    ensure!(
        opened.is_file()
            && opened.nlink() == 1
            && same_file(&named)
            && checked.as_ref().is_none_or(same_file),
        "invalid corpus lock"
    );
    lock.try_lock()
        .map_err(|_| anyhow::anyhow!("corpus lock unavailable"))?;
    Ok(CorpusLock(lock))
}

fn check_post_arm(
    root: &Path,
    journal: &Journal,
    spec: &CorpusSpec,
    sandbox: &RivalSandbox,
) -> Result<()> {
    journal.digests.compare(root)?;
    check_fresh(root, &spec.url, sandbox)?;
    ensure!(
        verify(root, spec, sandbox)?.is_reusable(),
        "pinned clone changed"
    );
    Ok(())
}

fn recovery_help(root: &Path, path: &Path) -> String {
    format!(
        "cannot use mode journal {}; restore write permission in {}, then remove the clone folder and this journal",
        path.display(),
        root.display()
    )
}

fn recover(root: &Path, path: &Path, check: impl FnOnce(&Journal) -> Result<()>) -> Result<()> {
    let help = || recovery_help(root, path);
    match fs::symlink_metadata(path) {
        Ok(_) => {
            // The journal authorizes mode recovery only. It does not authorize
            // replacement of a clone without the separate ownership record.
            match root.symlink_metadata() {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return remove_journal(path),
                Err(e) => return Err(e).with_context(help),
                Ok(_) => {}
            }
            let journal = Journal::read(path).with_context(help)?;
            journal.restore(root).with_context(help)?;
            check(&journal).with_context(help)?;
            remove_journal(path)?;
            bail!("previous run did not finish; modes restored and clone verified");
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e).with_context(help),
    }
}

fn remove_journal(path: &Path) -> Result<()> {
    fs::remove_file(path).with_context(|| format!("cannot remove mode journal {}", path.display()))
}

fn identity(root: &Path) -> Result<Option<String>> {
    match fs::symlink_metadata(root) {
        Ok(meta) if meta.is_dir() => Ok(Some(format!("{}:{}\n", meta.dev(), meta.ino()))),
        Ok(_) => Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn is_owned(root: &Path, record: &Path) -> Result<bool> {
    match fs::symlink_metadata(record) {
        Ok(_) => Ok(identity(root)?
            .is_some_and(|id| read_regular(record, 128).is_ok_and(|bytes| bytes == id.as_bytes()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.into()),
    }
}

struct RivalSource<'a> {
    root: &'a Path,
    owner: &'a Path,
    owned: bool,
    sandbox: &'a RivalSandbox,
}

impl CorpusSource for RivalSource<'_> {
    fn materialize(&self, spec: &CorpusSpec) -> Result<PathBuf> {
        self.materialize_with(spec, |path| {
            create_pinned_history_clone_with(
                &spec.url,
                &spec.commit,
                path,
                &|| self.sandbox.git_command(),
                &|root| check_fresh(root, &spec.url, self.sandbox),
            )
        })
    }

    fn verify_untouched(&self, spec: &CorpusSpec, root: &Path) -> Result<PinnedCloneState> {
        verify(root, spec, self.sandbox)
    }
}

impl RivalSource<'_> {
    fn materialize_with(
        &self,
        spec: &CorpusSpec,
        create: impl FnOnce(&Path) -> Result<()>,
    ) -> Result<PathBuf> {
        let replace = match fs::symlink_metadata(self.root) {
            Ok(_) => match check_fresh(self.root, &spec.url, self.sandbox) {
                Ok(()) => return Ok(self.root.into()),
                Err(e) if !self.owned => return Err(e),
                Err(_) => true,
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                match fs::remove_file(self.owner) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        return Err(e).with_context(|| {
                            format!(
                                "cannot remove stale ownership record {}",
                                self.owner.display()
                            )
                        });
                    }
                }
                false
            }
            Err(e) => return Err(e.into()),
        };
        let parent = self
            .root
            .parent()
            .ok_or_else(|| anyhow::anyhow!("missing corpus parent"))?;
        let stage = super::private_temp_builder().tempdir_in(parent)?;
        let clone = stage.path().join("clone");
        create(&clone)?;
        check_fresh(&clone, &spec.url, self.sandbox)?;
        ensure!(
            verify(&clone, spec, self.sandbox)?.is_reusable(),
            "fresh clone did not verify"
        );
        if replace {
            ensure!(
                is_owned(self.root, self.owner)?,
                "clone ownership not proven"
            );
            fs::remove_dir_all(self.root)?;
            fs::remove_file(self.owner)?;
        }
        let id = identity(&clone)?.ok_or_else(|| anyhow::anyhow!("clone ownership not proven"))?;
        // Reserve the record before installation. Its identity cannot authorize an old clone.
        let mut record = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(self.owner)
            .with_context(|| format!("cannot reserve {}", self.owner.display()))?;
        let install = (|| -> Result<()> {
            record
                .write_all(id.as_bytes())
                .and_then(|()| record.sync_all())
                .with_context(|| {
                    format!("cannot save ownership record {}", self.owner.display())
                })?;
            fs::rename(clone, self.root)
                .with_context(|| format!("cannot install clone {}", self.root.display()))
        })();
        if let Err(error) = install {
            fs::remove_file(self.owner).with_context(|| {
                format!("after {error:#}, cannot remove {}", self.owner.display())
            })?;
            return Err(error);
        }
        Ok(self.root.into())
    }
}

fn verify(root: &Path, spec: &CorpusSpec, sandbox: &RivalSandbox) -> Result<PinnedCloneState> {
    verify_pinned_clone_with(root, &spec.commit, &|| sandbox.git_command())
        .map_err(|_| anyhow::anyhow!("pinned clone verification failed"))
}

fn check_fresh(root: &Path, url: &str, sandbox: &RivalSandbox) -> Result<()> {
    let dot_git = root.join(".git");
    let bad_config = || anyhow::anyhow!(BAD_CONFIG);
    for dir in [
        root,
        &dot_git,
        &dot_git.join("objects"),
        &dot_git.join("objects/info"),
    ] {
        ensure!(
            fs::symlink_metadata(dir).is_ok_and(|meta| meta.is_dir()),
            BAD_CONFIG
        );
    }
    for redirect in [
        "commondir",
        "objects/info/alternates",
        "objects/info/http-alternates",
    ] {
        ensure!(
            matches!(fs::symlink_metadata(dot_git.join(redirect)), Err(e) if e.kind() == std::io::ErrorKind::NotFound),
            BAD_CONFIG
        );
    }
    let config = dot_git.join("config");
    read_regular(&config, CONFIG_LIMIT).map_err(|_| bad_config())?;
    let mut cmd = sandbox.git_command();
    cmd.args(["config", "--no-includes", "--file"])
        .arg(config)
        .args(["--null", "--list"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let out = output_with_timeout_capped(cmd, "read fresh clone config", 10, CONFIG_LIMIT)
        .map_err(|_| bad_config())?;
    ensure!(out.status.success() && out.cap_hit.is_none(), BAD_CONFIG);
    let text = std::str::from_utf8(&out.stdout).map_err(|_| bad_config())?;
    ensure!(fresh_keys(text, url, cfg!(target_os = "macos")), BAD_CONFIG);
    ControlDigests::check_hooks(&dot_git.join("hooks")).map_err(|_| anyhow::anyhow!(BAD_HOOKS))
}

fn fresh_keys(text: &str, url: &str, macos: bool) -> bool {
    let Some(text) = text.strip_suffix('\0') else {
        return false;
    };
    let mut keys = BTreeSet::new();
    let mut branch = None;
    for record in text.split('\0').take(17) {
        let Some((key, value)) = record.split_once('\n') else {
            return false;
        };
        if !keys.insert(key) {
            return false;
        }
        let bool_value = matches!(value, "true" | "false");
        let valid = match key {
            "core.repositoryformatversion" => value == "0",
            "core.filemode" | "core.logallrefupdates" => bool_value,
            "core.bare" => value == "false",
            "core.ignorecase" | "core.precomposeunicode" => macos && bool_value,
            "remote.origin.url" => value == url,
            "remote.origin.fetch" => value == "+refs/heads/*:refs/remotes/origin/*",
            _ => {
                let Some((name, field)) =
                    key.strip_prefix("branch.").and_then(|k| k.rsplit_once('.'))
                else {
                    return false;
                };
                if name.is_empty() || branch.is_some_and(|first| first != name) {
                    return false;
                }
                branch = Some(name);
                match field {
                    "remote" => value == "origin",
                    "merge" => value.strip_prefix("refs/heads/") == Some(name),
                    _ => false,
                }
            }
        };
        if !valid {
            return false;
        }
    }
    keys.contains("remote.origin.url") && keys.len() < 17
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::scoreboard::test_support::FixtureRepo;
    use std::os::unix::fs::{PermissionsExt, symlink};

    const URL: &str = "https://example.invalid/corpus.git";
    const CONFIG: &str = "[core]\nrepositoryformatversion = 0\nfilemode = true\nbare = false\nlogallrefupdates = true\n[remote \"origin\"]\nurl = https://example.invalid/corpus.git\nfetch = +refs/heads/*:refs/remotes/origin/*\n[branch \"main\"]\nremote = origin\nmerge = refs/heads/main\n";

    fn fixture() -> tempfile::TempDir {
        let clone = tempfile::tempdir().unwrap();
        fs::create_dir_all(clone.path().join(".git/hooks")).unwrap();
        fs::create_dir_all(clone.path().join(".git/info")).unwrap();
        fs::create_dir_all(clone.path().join(".git/objects/info")).unwrap();
        fs::write(clone.path().join(".git/config"), CONFIG).unwrap();
        fs::write(clone.path().join(".git/hooks/check.sample"), "sample").unwrap();
        clone
    }

    #[test]
    fn fresh_check_accepts_only_the_platform_keys() {
        let with_macos = format!(
            "remote.origin.url\n{URL}\0core.ignorecase\ntrue\0core.precomposeunicode\ntrue\0"
        );
        assert!(fresh_keys(&with_macos, URL, true));
        assert!(!fresh_keys(&with_macos, URL, false));
        let clone = fixture();
        let sandbox = super::super::RivalSandbox::new().unwrap();
        assert!(check_fresh(clone.path(), URL, &sandbox).is_ok());
        fs::write(
            clone.path().join(".git/config"),
            format!("{CONFIG}[core]\nignorecase = true\nprecomposeunicode = true\n"),
        )
        .unwrap();
        assert_eq!(
            check_fresh(clone.path(), URL, &sandbox).is_ok(),
            cfg!(target_os = "macos")
        );
    }

    #[test]
    fn fresh_check_rejects_extra_keys_and_foreign_origins() {
        let clone = fixture();
        let sandbox = super::super::RivalSandbox::new().unwrap();
        assert_eq!(
            check_fresh(clone.path(), "https://example.invalid/other.git", &sandbox)
                .unwrap_err()
                .to_string(),
            "repository config not fresh"
        );
        fs::write(
            clone.path().join(".git/config"),
            format!("{CONFIG}[core]\neditor = false\n"),
        )
        .unwrap();
        assert_eq!(
            check_fresh(clone.path(), URL, &sandbox)
                .unwrap_err()
                .to_string(),
            "repository config not fresh"
        );
    }

    #[test]
    fn fresh_check_rejects_redirects_and_non_directory_controls() {
        #[derive(Clone, Copy, Debug)]
        enum Change {
            Redirect,
            File,
            Link,
        }
        use Change::{File, Link, Redirect};
        let sandbox = RivalSandbox::new().unwrap();
        let cases = [
            (".git/commondir", Redirect),
            (".git/objects/info/alternates", Redirect),
            (".git/objects/info/http-alternates", Redirect),
            (".git", File),
            (".git", Link),
            (".git/objects", File),
            (".git/objects", Link),
            (".git/objects/info", File),
            (".git/objects/info", Link),
        ];
        let mut unexpected = Vec::new();
        for (path, change) in cases {
            let clone = fixture();
            let root = clone.path();
            check_fresh(root, URL, &sandbox).unwrap();
            let entry = root.join(path);
            let saved = root.join("saved");
            if matches!(change, File | Link) {
                fs::rename(&entry, &saved).unwrap();
            }
            match change {
                Redirect => fs::write(entry, "fixture\n").unwrap(),
                File => fs::write(entry, "gitdir: saved\n").unwrap(),
                Link => symlink(saved, entry).unwrap(),
            }
            let error = check_fresh(root, URL, &sandbox)
                .err()
                .map(|e| e.to_string());
            if error.as_deref() != Some(BAD_CONFIG) {
                unexpected.push((path, change, error));
            }
        }
        assert!(unexpected.is_empty(), "unexpected results: {unexpected:?}");
    }

    #[test]
    fn fresh_keys_rejects_each_changed_list() {
        let base = format!(
            "core.bare\nfalse\0remote.origin.url\n{URL}\0remote.origin.fetch\n+refs/heads/*:refs/remotes/origin/*\0branch.main.remote\norigin\0branch.main.merge\nrefs/heads/main\0"
        );
        assert!(fresh_keys(&base, URL, false));
        let cases = [
            (
                "second branch",
                format!(
                    "{base}branch.other.remote\norigin\0branch.other.merge\nrefs/heads/other\0"
                ),
            ),
            (
                "different merge branch",
                base.replace("refs/heads/main\0", "refs/heads/other\0"),
            ),
            ("duplicate key", format!("{base}core.bare\nfalse\0")),
            ("missing final NUL", base.trim_end_matches('\0').into()),
            ("bare", base.replace("core.bare\nfalse", "core.bare\ntrue")),
            (
                "different fetch refspec",
                base.replace("+refs/heads/*:refs/remotes/origin/*", "+refs/*:refs/*"),
            ),
        ];
        let accepted = cases
            .into_iter()
            .filter_map(|(case, config)| fresh_keys(&config, URL, false).then_some(case))
            .collect::<Vec<_>>();
        assert!(accepted.is_empty(), "accepted lists: {accepted:?}");
    }

    #[test]
    fn fresh_check_rejects_active_hooks_and_symlink_samples() {
        let clone = fixture();
        let sandbox = super::super::RivalSandbox::new().unwrap();
        let hooks = clone.path().join(".git/hooks");
        fs::rename(hooks.join("check.sample"), hooks.join("check")).unwrap();
        assert_eq!(
            check_fresh(clone.path(), URL, &sandbox)
                .unwrap_err()
                .to_string(),
            "hook present"
        );
        fs::rename(hooks.join("check"), hooks.join("check.sample")).unwrap();
        symlink("check.sample", hooks.join("link.sample")).unwrap();
        assert_eq!(
            check_fresh(clone.path(), URL, &sandbox)
                .unwrap_err()
                .to_string(),
            "hook present"
        );
    }

    fn spec(commit: String) -> CorpusSpec {
        CorpusSpec {
            name: "corpus".into(),
            url: URL.into(),
            commit,
            language: "Rust".into(),
        }
    }

    fn assert_error<T>(result: Result<T>, reason: &str) {
        assert_eq!(result.err().map(|e| e.to_string()).as_deref(), Some(reason));
    }

    fn clone_fixture(
        parent: &Path,
        sandbox: &RivalSandbox,
        origin: &FixtureRepo,
    ) -> Result<PathBuf> {
        let root = parent.join("corpus");
        let mut cmd = sandbox.git_command();
        cmd.args(["clone", "--quiet", "--no-local", "--"])
            .arg(origin.root())
            .arg(&root)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let out = output_with_timeout_capped(cmd, "clone test fixture", 10, 65536)?;
        ensure!(out.status.success(), "fixture clone failed");
        let mut cmd = sandbox.git_command();
        cmd.arg("-C")
            .arg(&root)
            .args(["remote", "set-url", "origin", URL])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let out = output_with_timeout_capped(cmd, "pin test origin", 10, 65536)?;
        ensure!(out.status.success(), "fixture pin failed");
        Ok(root)
    }

    fn mode(path: &Path) -> u32 {
        path.symlink_metadata().unwrap().mode() & 0o777
    }

    #[test]
    fn read_only_phase_writes_journal_and_restores_exact_modes() {
        let parent = tempfile::tempdir().unwrap();
        let sandbox = RivalSandbox::new().unwrap();
        let origin = FixtureRepo::new();
        origin.write("source.rs", "fn example() {}\n");
        let spec = spec(origin.commit_all("fixture"));
        let root = clone_fixture(parent.path(), &sandbox, &origin).unwrap();
        let object = root.join(".git/objects/pack/unchanged");
        fs::write(&object, "fixture").unwrap();
        fs::set_permissions(&object, fs::Permissions::from_mode(0o444)).unwrap();
        let config = root.join(".git/config");
        let before = mode(&config);
        let journal = parent.path().join("corpus.rivals-modes");
        let guard = CloneGuard::enter(parent.path(), &spec, &sandbox).unwrap();
        assert!(journal.is_file());
        assert_eq!(mode(&config), before & !0o222);
        assert_eq!(mode(guard.root()) & 0o222, 0);
        guard.finish().unwrap();
        assert_eq!(mode(&object), 0o444);
        assert_eq!(mode(&config), before);
        assert!(!journal.exists());
    }

    #[test]
    fn finish_releases_corpus_lock_while_a_duplicate_stays_open() -> Result<()> {
        let parent = tempfile::tempdir()?;
        let sandbox = RivalSandbox::new()?;
        let origin = FixtureRepo::new();
        let spec = spec(origin.commit_all("fixture"));
        clone_fixture(parent.path(), &sandbox, &origin)?;
        let guard = CloneGuard::enter(parent.path(), &spec, &sandbox)?;
        let duplicate = guard._lock.0.try_clone()?;

        guard.finish()?;

        let next = CloneGuard::enter(parent.path(), &spec, &sandbox)?;
        drop(duplicate);
        next.finish()
    }

    #[test]
    fn second_entry_keeps_first_entries_modes_and_journal() {
        let parent = tempfile::tempdir().unwrap();
        let sandbox = RivalSandbox::new().unwrap();
        let origin = FixtureRepo::new();
        let spec = spec(origin.commit_all("fixture"));
        let root = clone_fixture(parent.path(), &sandbox, &origin).unwrap();
        let config = root.join(".git/config");
        let original_modes = (mode(&root), mode(&config));
        let journal = parent.path().join("corpus.rivals-modes");
        let guard = CloneGuard::enter(parent.path(), &spec, &sandbox).unwrap();
        let original_journal = fs::read(&journal).unwrap();

        let second = CloneGuard::enter(parent.path(), &spec, &sandbox);

        assert_eq!(
            (mode(&root), mode(&config)),
            (original_modes.0 & !0o222, original_modes.1 & !0o222)
        );
        assert_eq!(fs::read(&journal).unwrap(), original_journal);
        assert_error(second, "corpus lock unavailable");
        guard.finish().unwrap();
    }

    #[test]
    fn entry_rejects_invalid_corpus_name_before_creating_sidecars() {
        let parent = tempfile::tempdir().unwrap();
        let sandbox = RivalSandbox::new().unwrap();
        let corpus_dir = parent.path().join("inputs");
        fs::create_dir(&corpus_dir).unwrap();
        let origin = FixtureRepo::new();
        let mut spec = spec(origin.commit_all("fixture"));
        clone_fixture(parent.path(), &sandbox, &origin).unwrap();
        spec.name = "../corpus".into();

        assert_error(
            CloneGuard::enter(&corpus_dir, &spec, &sandbox).and_then(CloneGuard::finish),
            "invalid corpus name",
        );

        assert!(!parent.path().join("corpus.rivals-lock").exists());
        assert!(!parent.path().join("corpus.rivals-modes").exists());
        assert!(!parent.path().join("corpus.rivals-owner").exists());
    }

    #[test]
    fn entry_rejects_sandbox_inside_clone_before_creating_sidecars() {
        let parent = tempfile::tempdir().unwrap();
        let outside = RivalSandbox::new().unwrap();
        let origin = FixtureRepo::new();
        let spec = spec(origin.commit_all("fixture"));
        let root = clone_fixture(parent.path(), &outside, &origin).unwrap();
        let temp = super::super::private_temp_builder()
            .tempdir_in(root.join(".git"))
            .unwrap();
        let sandbox = RivalSandbox {
            root: temp.path().canonicalize().unwrap(),
            _temp: temp,
        };
        for (_, name) in super::super::DIRECTORIES {
            fs::create_dir(sandbox.root().join(name)).unwrap();
        }

        assert_error(
            CloneGuard::enter(parent.path(), &spec, &sandbox).and_then(CloneGuard::finish),
            "sandbox must be outside the clone",
        );

        assert!(!parent.path().join("corpus.rivals-lock").exists());
        assert!(!parent.path().join("corpus.rivals-modes").exists());
    }

    fn assert_entry_rejects_linked_lock(link: impl FnOnce(&Path, &Path) -> std::io::Result<()>) {
        let parent = tempfile::tempdir().unwrap();
        let sandbox = RivalSandbox::new().unwrap();
        let origin = FixtureRepo::new();
        let spec = spec(origin.commit_all("fixture"));
        clone_fixture(parent.path(), &sandbox, &origin).unwrap();
        let target = parent.path().join("target");
        let lock = parent.path().join("corpus.rivals-lock");
        fs::write(&target, "original contents").unwrap();
        link(&target, &lock).unwrap();

        assert_error(
            CloneGuard::enter(parent.path(), &spec, &sandbox).and_then(CloneGuard::finish),
            "invalid corpus lock",
        );

        assert_eq!(fs::read_to_string(target).unwrap(), "original contents");
        assert!(!parent.path().join("corpus.rivals-modes").exists());
    }

    #[test]
    fn entry_rejects_a_symbolic_link_lock() {
        assert_entry_rejects_linked_lock(|target, lock| symlink(target, lock));
    }

    #[test]
    fn entry_rejects_a_hard_link_lock() {
        assert_entry_rejects_linked_lock(|target, lock| fs::hard_link(target, lock));
    }

    #[test]
    fn corpus_lock_must_match_the_checked_entry() {
        let fixture = tempfile::tempdir().unwrap();
        let lock = fixture.path().join("corpus.rivals-lock");
        let original = fixture.path().join("original");
        fs::write(&lock, b"original").unwrap();

        let result = open_corpus_lock(&lock, || {
            fs::rename(&lock, &original).unwrap();
            fs::write(&lock, b"replacement").unwrap();
        });

        assert_error(result, "invalid corpus lock");
    }

    #[test]
    fn corpus_lock_must_have_one_link_at_open() {
        let fixture = tempfile::tempdir().unwrap();
        let lock = fixture.path().join("corpus.rivals-lock");
        fs::write(&lock, b"original").unwrap();

        let result = open_corpus_lock(&lock, || {
            fs::hard_link(&lock, fixture.path().join("second-name")).unwrap();
        });

        assert_error(result, "invalid corpus lock");
    }

    #[test]
    fn drop_restores_modes_and_next_owned_run_exits_after_recovery() {
        let parent = tempfile::tempdir().unwrap();
        let sandbox = RivalSandbox::new().unwrap();
        let origin = FixtureRepo::new();
        let spec = spec(origin.commit_all("fixture"));
        let root = clone_fixture(parent.path(), &sandbox, &origin).unwrap();
        fs::write(
            parent.path().join("corpus.rivals-owner"),
            identity(&root).unwrap().unwrap(),
        )
        .unwrap();
        let config = root.join(".git/config");
        let before = mode(&config);
        drop(CloneGuard::enter(parent.path(), &spec, &sandbox).unwrap());
        assert_eq!(mode(&config), before);
        let journal = parent.path().join("corpus.rivals-modes");
        let pending = Journal::read(&journal).unwrap();
        pending
            .make_read_only(&root.canonicalize().unwrap())
            .unwrap();
        assert_error(
            CloneGuard::enter(parent.path(), &spec, &sandbox),
            "previous run did not finish; modes restored and clone verified",
        );
        assert_eq!(mode(&config), before);
        assert!(!journal.exists());
    }

    #[test]
    fn recovery_discards_journal_when_clone_is_gone() {
        let clone = fixture();
        let root = clone.path().canonicalize().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("modes");
        Journal::capture(&root).unwrap().write(&path).unwrap();
        clone.close().unwrap();

        recover(&root, &path, |_| bail!("absent clone must not be checked")).unwrap();

        assert!(!path.exists());
    }

    #[test]
    fn journal_does_not_overwrite_existing_data() {
        let clone = fixture();
        let journal = Journal::capture(&clone.path().canonicalize().unwrap()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("modes");
        fs::write(&path, "prior run").unwrap();
        assert!(journal.write(&path).is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "prior run");
    }

    #[test]
    fn journal_with_the_wrong_or_missing_identity_changes_no_modes() {
        let clone = fixture();
        let root = clone.path().canonicalize().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("modes");
        let pending = Journal::capture(&root).unwrap();
        let original = serde_json::to_value(&pending).unwrap();
        pending.make_read_only(&root).unwrap();
        let protected = serde_json::to_value(Journal::capture(&root).unwrap()).unwrap();
        for (identity, reason) in [
            (
                Some(serde_json::json!({"dev": 0, "ino": 0})),
                "mode journal root changed",
            ),
            (None, "mode journal invalid"),
        ] {
            let mut journal = original.clone();
            if let Some(identity) = identity {
                journal["root_identity"] = identity;
            } else {
                journal.as_object_mut().unwrap().remove("root_identity");
            }
            fs::write(&path, serde_json::to_vec(&journal).unwrap()).unwrap();
            let result = recover(&root, &path, |_| {
                bail!("invalid journal must not be checked")
            });
            let actual = serde_json::to_value(Journal::capture(&root).unwrap()).unwrap();
            pending.restore(&root).unwrap();
            let error = format!("{:#}", result.unwrap_err());
            assert!(error.contains(reason), "{error}");
            assert!(error.contains(path.to_str().unwrap()), "{error}");
            assert!(error.contains("restore write permission"), "{error}");
            assert_eq!(actual, protected);
            assert!(path.is_file());
            pending.make_read_only(&root).unwrap();
        }
        pending.restore(&root).unwrap();
    }

    #[test]
    fn working_tree_change_fails_post_restore_verification() {
        let parent = tempfile::tempdir().unwrap();
        let sandbox = RivalSandbox::new().unwrap();
        let origin = FixtureRepo::new();
        let spec = spec(origin.commit_all("fixture"));
        let root = clone_fixture(parent.path(), &sandbox, &origin).unwrap();
        let guard = CloneGuard::enter(parent.path(), &spec, &sandbox).unwrap();
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(root.join("untracked"), "fixture").unwrap();
        assert_error(guard.finish(), "pinned clone changed");
        assert!(parent.path().join("corpus.rivals-modes").exists());
    }

    #[test]
    fn changed_controls_fail_closed_and_keep_journal() {
        let parent = tempfile::tempdir().unwrap();
        let sandbox = RivalSandbox::new().unwrap();
        let origin = FixtureRepo::new();
        let spec = spec(origin.commit_all("fixture"));
        for (path, reason) in [
            ("config", "repository config changed"),
            ("hooks/change.sample", "hooks changed"),
            ("info/exclude", "info changed"),
        ] {
            let dir = tempfile::tempdir_in(parent.path()).unwrap();
            let root = clone_fixture(dir.path(), &sandbox, &origin).unwrap();
            let file = root.join(".git").join(path);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            if path != "config" {
                fs::write(&file, "sample").unwrap();
            }
            let guard = CloneGuard::enter(dir.path(), &spec, &sandbox).unwrap();
            fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
            // Keep valid Git syntax so the test requires a digest, not a parse error.
            writeln!(
                OpenOptions::new().append(true).open(file).unwrap(),
                "# change"
            )
            .unwrap();
            assert_error(guard.finish(), reason);
            let journal = dir.path().join("corpus.rivals-modes");
            let baseline = fs::read(&journal).unwrap();
            for _ in 0..2 {
                let error = CloneGuard::enter(dir.path(), &spec, &sandbox)
                    .err()
                    .unwrap();
                assert!(format!("{error:#}").contains(reason), "{error:#}");
                assert_eq!(fs::read(&journal).unwrap(), baseline);
            }
        }
    }

    #[test]
    fn restore_refuses_replacement_and_does_not_chmod_link_target() {
        let parent = tempfile::tempdir().unwrap();
        let sandbox = RivalSandbox::new().unwrap();
        let origin = FixtureRepo::new();
        origin.write("source.rs", "test");
        let outside = parent.path().join("outside");
        fs::write(&outside, "outside").unwrap();
        symlink(&outside, origin.root().join("link")).unwrap();
        let spec = spec(origin.commit_all("fixture"));
        let root = clone_fixture(parent.path(), &sandbox, &origin).unwrap();
        let original_mode = mode(&outside);
        let guard = CloneGuard::enter(parent.path(), &spec, &sandbox).unwrap();
        assert_eq!(mode(&outside), original_mode);
        fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
        fs::remove_file(root.join("source.rs")).unwrap();
        symlink(&outside, root.join("source.rs")).unwrap();
        let journal = parent.path().join("corpus.rivals-modes");
        for result in [
            guard.finish(),
            CloneGuard::enter(parent.path(), &spec, &sandbox).map(|_| ()),
        ] {
            let error = format!("{:#}", result.unwrap_err());
            assert!(error.contains("clone modes not restored"), "{error}");
            assert!(error.contains(journal.to_str().unwrap()), "{error}");
            assert!(error.contains("restore write permission"), "{error}");
        }
        assert_eq!(mode(&outside), original_mode);
        assert!(journal.is_file());
    }

    #[test]
    fn foreign_clone_fails_fresh_check_before_in_clone_git() {
        let parent = tempfile::tempdir().unwrap();
        let sandbox = RivalSandbox::new().unwrap();
        let origin = FixtureRepo::new();
        origin.write("source.rs", "fn example() {}\n");
        let spec = spec(origin.commit_all("fixture"));
        let root = clone_fixture(parent.path(), &sandbox, &origin).unwrap();
        let script = parent.path().canonicalize().unwrap().join("fsmonitor.sh");
        let marker = script.with_file_name("fsmonitor-ran");
        fs::write(&script, "#!/bin/sh\n: > \"${0%/*}/fsmonitor-ran\"\n").unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        writeln!(
            OpenOptions::new()
                .append(true)
                .open(root.join(".git/config"))
                .unwrap(),
            "[core]\n\tfsmonitor = {}",
            script.display()
        )
        .unwrap();

        let result = CloneGuard::enter(parent.path(), &spec, &sandbox);

        assert!(!marker.exists(), "Git ran the fixture script");
        assert_error(result, BAD_CONFIG);
        assert!(root.is_dir());
        assert!(!parent.path().join("corpus.rivals-modes").exists());
    }

    fn stage_fixture(path: &Path, sandbox: &RivalSandbox, origin: &FixtureRepo) -> Result<()> {
        let root = clone_fixture(path.parent().unwrap(), sandbox, origin)?;
        Ok(fs::rename(root, path)?)
    }

    #[test]
    fn missing_clone_replaces_stale_owner_record() {
        let parent = tempfile::tempdir().unwrap();
        let sandbox = RivalSandbox::new().unwrap();
        let origin = FixtureRepo::new();
        let spec = spec(origin.commit_all("fixture"));
        let root = parent.path().join("corpus");
        let owner = parent.path().join("corpus.rivals-owner");
        fs::write(&owner, "stale").unwrap();
        let source = RivalSource {
            root: &root,
            owner: &owner,
            owned: false,
            sandbox: &sandbox,
        };

        source
            .materialize_with(&spec, |path| stage_fixture(path, &sandbox, &origin))
            .unwrap();

        assert!(is_owned(&root, &owner).unwrap());
    }

    #[test]
    fn failed_clone_install_removes_reservation_and_allows_retry() {
        let parent = tempfile::tempdir().unwrap();
        let sandbox = RivalSandbox::new().unwrap();
        let origin = FixtureRepo::new();
        let spec = spec(origin.commit_all("fixture"));
        let root = parent.path().join("corpus");
        let owner = parent.path().join("corpus.rivals-owner");
        let source = RivalSource {
            root: &root,
            owner: &owner,
            owned: false,
            sandbox: &sandbox,
        };
        let blocker = root.join("blocker");
        let error = source
            .materialize_with(&spec, |path| {
                stage_fixture(path, &sandbox, &origin)?;
                fs::create_dir_all(&root)?;
                Ok(fs::write(&blocker, "keep")?)
            })
            .unwrap_err();

        assert!(!owner.exists());
        assert!(format!("{error:#}").contains(&format!("cannot install clone {}", root.display())));
        assert_eq!(fs::read_to_string(&blocker).unwrap(), "keep");
        fs::remove_dir_all(&root).unwrap();
        source
            .materialize_with(&spec, |path| stage_fixture(path, &sandbox, &origin))
            .unwrap();
        assert!(is_owned(&root, &owner).unwrap());
    }

    #[test]
    fn failed_reservation_keeps_existing_owner_record() {
        let parent = tempfile::tempdir().unwrap();
        let sandbox = RivalSandbox::new().unwrap();
        let origin = FixtureRepo::new();
        let spec = spec(origin.commit_all("fixture"));
        let root = parent.path().join("corpus");
        let owner = parent.path().join("corpus.rivals-owner");
        let source = RivalSource {
            root: &root,
            owner: &owner,
            owned: false,
            sandbox: &sandbox,
        };

        let error = source
            .materialize_with(&spec, |path| {
                stage_fixture(path, &sandbox, &origin)?;
                Ok(fs::write(&owner, "existing")?)
            })
            .unwrap_err();

        assert!(format!("{error:#}").contains(&format!("cannot reserve {}", owner.display())));
        assert_eq!(fs::read_to_string(&owner).unwrap(), "existing");
        assert!(!root.exists());
    }

    #[test]
    fn changed_owner_record_leaves_old_clone_intact() {
        let parent = tempfile::tempdir().unwrap();
        let sandbox = RivalSandbox::new().unwrap();
        let origin = FixtureRepo::new();
        let spec = spec(origin.commit_all("fixture"));
        let root = clone_fixture(parent.path(), &sandbox, &origin).unwrap();
        let hook = root.join(".git/hooks/active");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, "original contents").unwrap();
        let owner = parent.path().join("corpus.rivals-owner");
        let old_id = identity(&root).unwrap().unwrap();
        fs::write(&owner, &old_id).unwrap();
        let source = RivalSource {
            root: &root,
            owner: &owner,
            owned: is_owned(&root, &owner).unwrap(),
            sandbox: &sandbox,
        };

        let result = source.materialize_with(&spec, |path| {
            stage_fixture(path, &sandbox, &origin)?;
            fs::write(&owner, "changed\n")?;
            Ok(())
        });

        assert_eq!(identity(&root).unwrap().as_deref(), Some(old_id.as_str()));
        assert_eq!(fs::read_to_string(hook).unwrap(), "original contents");
        assert_eq!(fs::read_to_string(owner).unwrap(), "changed\n");
        assert_error(result, "clone ownership not proven");
    }

    #[test]
    fn owned_clone_with_extra_hook_is_replaced_and_record_tracks_new_inode() {
        let parent = tempfile::tempdir().unwrap();
        let sandbox = RivalSandbox::new().unwrap();
        let origin = FixtureRepo::new();
        let spec = spec(origin.commit_all("fixture"));
        let root = clone_fixture(parent.path(), &sandbox, &origin).unwrap();
        let hook = root.join(".git/hooks/active");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, "fixture").unwrap();
        let owner = parent.path().join("corpus.rivals-owner");
        let old_id = identity(&root).unwrap().unwrap();
        fs::write(&owner, &old_id).unwrap();
        let source = RivalSource {
            root: &root,
            owner: &owner,
            owned: true,
            sandbox: &sandbox,
        };
        source
            .materialize_with(&spec, |path| {
                clone_fixture(path.parent().unwrap(), &sandbox, &origin)
                    .and_then(|from| Ok(fs::rename(from, path)?))
            })
            .unwrap();
        assert!(!hook.exists());
        assert_ne!(fs::read_to_string(&owner).unwrap(), old_id);
        assert!(is_owned(&root, &owner).unwrap());
    }
}
