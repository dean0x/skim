//! Project-root discovery and git directory lookup.
//!
//! Pure file I/O — no git binary subprocess, no libgit2 dependency.
//! Handles ordinary repos (`.git/` directory), linked worktrees (`.git` file),
//! and subdirectory roots that adopt an enclosing repository.
//!
//! All reads are bounded and all failures are soft: a git directory that cannot
//! be read is reported as `None`.
//!
//! `resolve_git_dir` resolves ONE directory and never walks up. Ancestor
//! discovery lives in [`walk_up`], the bounded ancestor scan that finds the
//! root of a query. [`find_repository`] builds on it for a root with NO `.git`
//! at all: it adopts the nearest enclosing repository, so `--root <subdir>` and
//! a bare invocation from that subdirectory agree.
//!
//! An ancestor `.git` is adopted only when the current user owns it, as git
//! does by default. The start folder is never checked: the user chose it.

use std::path::{Path, PathBuf};

use super::args::UsageError;

// ============================================================================
// Byte caps for untrusted file reads
// ============================================================================

/// Maximum bytes read from the `commondir` file inside a linked-worktree gitdir.
/// Generous cap — a path is never longer than this.
const MAX_COMMONDIR_BYTES: u64 = 4096;

/// Maximum bytes read from the `.git` file pointer.
/// The pointer is "gitdir: <absolute-path>\n" — 512 bytes is generous.
const MAX_REF_BYTES: u64 = 512;

// ============================================================================
// Git directory resolution
// ============================================================================

/// Maximum number of ancestors to traverse when looking for a `.git` root.
/// 256 ancestors is far beyond any real filesystem depth.
pub(super) const MAX_ANCESTORS: usize = 256;

/// Most entries of `GIT_CEILING_DIRECTORIES` that the root walk reads.
pub(super) const MAX_CEILING_ENTRIES: usize = 64;

/// Whether the current user owns a `.git` entry. It is a plain function so a
/// test can put a stand-in in [`RootRules::owns`]; a test cannot change the
/// owner of a file.
pub(super) type OwnerCheck = fn(&Path) -> bool;

/// The folders where the ancestor walk for a repository root must stop, and
/// the owner rule for the `.git` entry it finds.
///
/// The walk never steps into a ceiling folder, never reaches the home folder
/// from below, and never reaches the filesystem root from below. A start folder
/// is never excluded: it can be a ceiling, the home folder or `/` itself.
#[derive(Debug, Clone)]
pub(in crate::cmd) struct RootRules {
    pub(super) ceilings: Vec<PathBuf>,
    pub(super) home: Option<PathBuf>,
    /// How many absolute entries of `GIT_CEILING_DIRECTORIES` lie past the
    /// first [`MAX_CEILING_ENTRIES`]. Those entries are not read, so when this
    /// is not zero the walk does not go up at all: it cannot pass a ceiling it
    /// did not read.
    pub(super) ceilings_dropped: usize,
    /// Whether the current user owns the `.git` entry at a path.
    pub(super) owns: OwnerCheck,
}

#[cfg(test)]
impl Default for RootRules {
    fn default() -> Self {
        RootRules {
            ceilings: Vec::new(),
            home: None,
            ceilings_dropped: 0,
            owns: owned_by_current_user,
        }
    }
}

impl RootRules {
    /// Use a stand-in for the owner check without file owner permissions.
    #[cfg(all(test, unix))]
    pub(in crate::cmd) fn with_owner_check(owns: OwnerCheck) -> Self {
        Self {
            owns,
            ..Self::default()
        }
    }

    /// Read `GIT_CEILING_DIRECTORIES` and the home folder of this process.
    /// Use this constructor in production.
    pub(in crate::cmd) fn from_env() -> Self {
        let (ceilings, ceilings_dropped) = std::env::var_os("GIT_CEILING_DIRECTORIES")
            .map(|value| (parse_ceilings(&value), dropped_ceilings(&value)))
            .unwrap_or_default();
        let home = dirs::home_dir().and_then(|home| home.canonicalize().ok());
        RootRules {
            ceilings,
            home,
            ceilings_dropped,
            owns: owned_by_current_user,
        }
    }

    /// Whether the walk ends before `candidate`, an ancestor of the start.
    fn stops_at(&self, candidate: &Path) -> bool {
        self.ceilings_dropped > 0
            || candidate.parent().is_none()
            || self.home.as_deref() == Some(candidate)
            || self.ceilings.iter().any(|c| c == candidate)
    }
}

/// Whether the current user owns the `.git` entry at `dot_git`, the rule git
/// applies by default. An entry that cannot be examined is not owned.
fn owned_by_current_user(dot_git: &Path) -> bool {
    gix::sec::identity::is_path_owned_by_current_user(dot_git).unwrap_or(false)
}

/// The usable entries of a `GIT_CEILING_DIRECTORIES` value: the first
/// [`MAX_CEILING_ENTRIES`] absolute paths. An entry is kept as written, and its
/// canonical form is added when that differs, because the walk compares
/// canonical paths.
fn parse_ceilings(value: &std::ffi::OsStr) -> Vec<PathBuf> {
    let mut ceilings = Vec::new();
    for entry in std::env::split_paths(value)
        .filter(|p| p.is_absolute())
        .take(MAX_CEILING_ENTRIES)
    {
        if let Ok(canonical) = entry.canonicalize()
            && canonical != entry
        {
            ceilings.push(canonical);
        }
        ceilings.push(entry);
    }
    ceilings
}

/// How many absolute entries of a `GIT_CEILING_DIRECTORIES` value lie past the
/// ones [`parse_ceilings`] reads. The count is exact; its only bound is the
/// length of the value, which the operating system limits.
fn dropped_ceilings(value: &std::ffi::OsStr) -> usize {
    std::env::split_paths(value)
        .filter(|p| p.is_absolute())
        .skip(MAX_CEILING_ENTRIES)
        .count()
}

/// Where the walk up from a start folder ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Walk {
    /// The folder with the nearest `.git` entry: the start folder, or an
    /// ancestor that the current user owns.
    Found(PathBuf),
    /// No `.git` entry within the [`MAX_ANCESTORS`] bound, or a ceiling, the
    /// home folder or `/` ended the walk first.
    NotFound,
    /// The nearest ancestor with a `.git` entry holds one that another user
    /// owns. The walk stopped below this folder.
    NotOwned(PathBuf),
}

impl Walk {
    /// The folder a query takes as its root when the walk started at `start`:
    /// the repository folder, else `start` itself.
    pub(super) fn root(&self, start: &Path) -> PathBuf {
        match self {
            Walk::Found(top) => top.clone(),
            Walk::NotFound | Walk::NotOwned(_) => start.to_path_buf(),
        }
    }
}

/// Walk up from `canonical` (a pre-canonicalized path) looking for the nearest
/// ancestor that contains a `.git` entry, under `rules`.
///
/// An ancestor `.git` that `rules.owns` does not accept ends the walk with
/// [`Walk::NotOwned`]: git refuses such a repository by default, and the walk
/// must not adopt a tree that the user did not choose. The `.git` entry of the
/// start folder itself is not checked.
///
/// The caller is responsible for canonicalizing `canonical` first, to avoid a
/// redundant O(path depth) syscall chain when the caller already holds a
/// canonical path.
pub(super) fn walk_up(canonical: &Path, rules: &RootRules) -> Walk {
    let mut current = canonical;
    for _ in 0..MAX_ANCESTORS {
        if current != canonical && rules.stops_at(current) {
            break;
        }
        let dot_git = current.join(".git");
        if dot_git.exists() {
            if current != canonical && !(rules.owns)(&dot_git) {
                return Walk::NotOwned(current.to_path_buf());
            }
            return Walk::Found(current.to_path_buf());
        }
        match current.parent() {
            Some(parent) => current = parent,
            None => break,
        }
    }
    Walk::NotFound
}

/// Command-specific phrases for the shared scan root notices.
pub(in crate::cmd) struct RootWords {
    pub(in crate::cmd) refusal: &'static str,
    pub(in crate::cmd) implicit_lead: &'static str,
    pub(in crate::cmd) not_owned: &'static str,
    pub(in crate::cmd) ceiling_reads: &'static str,
    pub(in crate::cmd) skipped: &'static str,
    pub(in crate::cmd) show_path: fn(&Path) -> String,
}

pub(super) const SEARCH_ROOT_WORDS: RootWords = RootWords {
    refusal: "refusing to search / implicitly; pass --root /",
    implicit_lead: "searching",
    not_owned: "the search does not go above",
    ceiling_reads: "the search reads the first",
    skipped: "are not searched",
    show_path: |path| format!("{path:?}"),
};

/// The folder a query scans, and its optional root notice.
#[derive(Debug, PartialEq, Eq)]
pub(in crate::cmd) struct ScanRoot {
    pub(in crate::cmd) path: PathBuf,
    /// Set when the query adopts a different folder or the walk is constrained.
    pub(in crate::cmd) notice: Option<String>,
}

/// Decide the folder to scan.
///
/// With `--root` the folder must exist. Without it the root is the repository
/// that holds `cwd` (the nearest ancestor with a `.git` entry that the user
/// owns), found under `rules`; outside a repository it is `cwd` alone. Nothing
/// implicit reaches `/` or the home folder from below. `cwd` is canonical.
///
/// A walk that does not go up for a reason the user cannot see (too many
/// ceiling entries, a `.git` entry that another user owns) gives a notice on
/// both paths.
///
/// # Errors
///
/// [`UsageError`] for a missing or non-folder `--root`, and for an implicit
/// scan from `/`.
pub(in crate::cmd) fn resolve_scan_root(
    explicit: Option<&Path>,
    cwd: &Path,
    rules: &RootRules,
    words: &RootWords,
) -> Result<ScanRoot, UsageError> {
    if let Some(dir) = explicit {
        let show = || (words.show_path)(dir);
        let canonical = dir
            .canonicalize()
            .map_err(|e| UsageError::new(format!("--root {}: {e}", show())))?;
        if !canonical.is_dir() {
            return Err(UsageError::new(format!(
                "--root {} is not a directory",
                show()
            )));
        }
        let notice = walk_notice(&canonical, &walk_up(&canonical, rules), rules, words);
        return Ok(ScanRoot {
            path: canonical,
            notice,
        });
    }
    if cwd.parent().is_none() {
        return Err(UsageError::new(words.refusal));
    }
    let walk = walk_up(cwd, rules);
    let path = walk.root(cwd);
    let notice = walk_notice(&path, &walk, rules, words).or_else(|| {
        (path != cwd).then(|| {
            format!(
                "{} {} (the repository that holds the current folder)",
                words.implicit_lead,
                (words.show_path)(&path)
            )
        })
    });
    Ok(ScanRoot { path, notice })
}

/// The notice for a walk that did not go up from `path` for a reason that the
/// user did not choose. `None` when the walk found a repository, or ended for
/// a reason the user set on purpose (a ceiling, the home folder, `/`).
///
/// A dropped ceiling entry can hide tracked hidden and ignored files, so the
/// notice states the exact count of the entries read and dropped.
fn walk_notice(path: &Path, walk: &Walk, rules: &RootRules, words: &RootWords) -> Option<String> {
    match walk {
        Walk::Found(_) => None,
        Walk::NotOwned(ancestor) => Some(format!(
            "the .git entry in {} belongs to another user; \
             {} {} to find a repository",
            (words.show_path)(ancestor),
            words.not_owned,
            (words.show_path)(path)
        )),
        Walk::NotFound if rules.ceilings_dropped > 0 => Some(format!(
            "GIT_CEILING_DIRECTORIES has {} entries; {} {} and drops {}. \
             It does not go above {} to find a repository, \
             so the tracked files that the walk skips (hidden and ignored files) {}",
            MAX_CEILING_ENTRIES.saturating_add(rules.ceilings_dropped),
            words.ceiling_reads,
            MAX_CEILING_ENTRIES,
            rules.ceilings_dropped,
            (words.show_path)(path),
            words.skipped,
        )),
        Walk::NotFound => None,
    }
}

/// Resolve the git directory for a project root.
///
/// - If `.git` is a **directory**, returns it directly.
/// - If `.git` is a **file** (worktree), parses the `gitdir: <path>` pointer
///   and returns the resolved target path.
/// - Returns `None` when `.git` doesn't exist.
///
/// This mirrors git's own resolution logic for `git rev-parse --git-dir`.
/// A BARE repo has no `.git` entry, so this returns `None` for it.
pub(in crate::cmd) fn resolve_git_dir(project_root: &Path) -> Option<PathBuf> {
    use std::io::Read as _;

    let dot_git = project_root.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    if dot_git.is_file() {
        // Worktree: .git is a file containing "gitdir: <absolute-or-relative-path>"
        // Bounded read: AD-412-4 — the .git pointer file is repository-controlled.
        let mut content = String::new();
        std::fs::File::open(&dot_git)
            .ok()?
            .take(MAX_REF_BYTES)
            .read_to_string(&mut content)
            .ok()?;
        let gitdir_line = content.lines().find(|l| l.starts_with("gitdir:"))?;
        let target = gitdir_line.strip_prefix("gitdir:").map(str::trim)?;
        let target_path = PathBuf::from(target);
        if target_path.is_absolute() {
            Some(target_path)
        } else {
            // Relative to the directory containing the .git file
            Some(project_root.join(target_path))
        }
    } else {
        None
    }
}

/// The repository that holds a root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::cmd) struct Repository {
    /// The top folder of the repository; the root itself when it has a `.git`
    /// entry.
    pub(in crate::cmd) top: PathBuf,
    /// The root relative to `top`; empty when the root is `top`.
    pub(super) prefix: PathBuf,
}

/// What the lookup of the repository that holds a root found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::cmd) enum RepoLookup {
    /// The root is in this repository.
    Within(Repository),
    /// No repository the search may use holds the root: there is none within
    /// the walk bounds, or the walk stopped (a ceiling, the home folder, `/`,
    /// or a `.git` entry that another user owns). The file walk is then the
    /// whole universe.
    Outside,
    /// The lookup cannot resolve the root or use its repository. The text
    /// says why. There is no partial universe for it: tracked files would
    /// leave the answer with no count.
    Unresolved(String),
}

/// Look up the repository for a root from a sibling command.
/// Canonicalize `root` before the walk. Return [`RepoLookup::Unresolved`] if
/// the path cannot be resolved.
#[allow(dead_code)] // Used in tests and available to sibling commands.
pub(in crate::cmd) fn lookup_repository(root: &Path, rules: &RootRules) -> RepoLookup {
    let canonical = match root.canonicalize() {
        Ok(canonical) => canonical,
        Err(e) => return RepoLookup::Unresolved(format!("cannot resolve {root:?}: {e}")),
    };
    find_repository(&canonical, rules)
}

/// Find the repository that holds `root`: `root` itself when it has a `.git`
/// entry, else the nearest enclosing repository under `rules`.
///
/// Pass a canonical path. Sibling commands use [`lookup_repository`] instead.
/// A repository is `Unresolved` when `root` holds a `.git` entry that cannot be
/// examined, or when the enclosing repository found has no readable git
/// directory or `HEAD` file. Only "no repository" gives `Outside`.
pub(super) fn find_repository(root: &Path, rules: &RootRules) -> RepoLookup {
    // `try_exists` tells "absent" from "exists but unreadable": a permission
    // error on `.git` must not trigger the adoption of an enclosing repository.
    match root.join(".git").try_exists() {
        Ok(true) => {
            return RepoLookup::Within(Repository {
                top: root.to_path_buf(),
                prefix: PathBuf::new(),
            });
        }
        Ok(false) => {}
        Err(e) => {
            return RepoLookup::Unresolved(format!(
                "cannot look for a .git entry in {root:?}: {e}"
            ));
        }
    }
    let top = match walk_up(root, rules) {
        Walk::Found(top) => top,
        Walk::NotFound | Walk::NotOwned(_) => return RepoLookup::Outside,
    };
    // The top folder must contain `root`, and have a git dir with a readable
    // HEAD file.
    let Ok(prefix) = root.strip_prefix(&top) else {
        return RepoLookup::Unresolved(format!("{root:?} is not inside {top:?}"));
    };
    let prefix = prefix.to_path_buf();
    let Some(git_dir) = resolve_git_dir(&top) else {
        return RepoLookup::Unresolved(format!("the .git entry of {top:?} cannot be read"));
    };
    if !git_dir.join("HEAD").is_file() {
        return RepoLookup::Unresolved(format!(
            "the git directory {git_dir:?} has no readable HEAD file"
        ));
    }
    RepoLookup::Within(Repository { top, prefix })
}

/// The nearest enclosing git repository of `project_root`, when
/// `project_root` itself has no `.git` entry of its own.
///
/// Returns `None` when `project_root` already has a `.git` entry (never
/// re-point it), when no usable enclosing repository is found, and for every
/// failure of the lookup: this serves the removal of old hooks, which takes no
/// action on a repository it cannot read.
pub(super) fn resolve_repo_toplevel(project_root: &Path) -> Option<PathBuf> {
    if project_root.join(".git").try_exists().unwrap_or(true) {
        return None;
    }
    let canonical = project_root.canonicalize().ok()?;
    match find_repository(&canonical, &RootRules::from_env()) {
        RepoLookup::Within(repository) => Some(repository.top),
        RepoLookup::Outside | RepoLookup::Unresolved(_) => None,
    }
}

// ============================================================================
// Commondir resolution (linked-worktree ladder)
// ============================================================================

/// Resolve the `commondir` of a linked-worktree gitdir.
///
/// The `commondir` file is the shared store for a linked worktree — all
/// global refs (branches, tags) and the shared `hooks` folder live in the main
/// repo's gitdir; the per-worktree gitdir only holds HEAD and per-worktree
/// state.
///
/// A linked worktree's gitdir (e.g. `.git/worktrees/<name>/`) contains a
/// `commondir` file pointing at the main repo's gitdir.
pub(in crate::cmd) fn resolve_common_dir(git_dir: &Path) -> Option<PathBuf> {
    use std::io::Read as _;
    let file = std::fs::File::open(git_dir.join("commondir")).ok()?;
    let mut buf = String::new();
    if file
        .take(MAX_COMMONDIR_BYTES)
        .read_to_string(&mut buf)
        .is_err()
    {
        if crate::debug::is_debug_enabled() {
            eprintln!(
                "skim search [debug]: commondir unreadable in {:?}",
                git_dir.display().to_string(),
            );
        }
        return None;
    }
    let first = buf.lines().next()?.trim();
    if first.is_empty() {
        return None;
    }
    let raw = PathBuf::from(first);
    // AD-413-2: a relative `commondir` resolves against the WORKTREE GITDIR (git's
    // default content is `"../.."`); an absolute one is used as-is. Same `is_absolute()`
    // branch shape as `resolve_git_dir`, DIFFERENT anchor: `commondir` resolves against
    // `git_dir`, not `project_root` (unlike resolve_git_dir, which anchors its relative
    // `.git` pointer against project_root) — anchoring on `project_root` lands
    // two levels above the worktree root.
    let joined = if raw.is_absolute() {
        raw
    } else {
        git_dir.join(raw)
    };
    let canonical = match joined.canonicalize() {
        Ok(p) => p,
        Err(_) => {
            if crate::debug::is_debug_enabled() {
                eprintln!(
                    "skim search [debug]: commondir target is not a git dir ({:?})",
                    joined.display().to_string(),
                );
            }
            return None;
        }
    };
    if !canonical.is_dir() || !canonical.join("HEAD").is_file() {
        // AD-413-3 sanity gate: the target must be a directory containing HEAD.
        if crate::debug::is_debug_enabled() {
            eprintln!(
                "skim search [debug]: commondir target is not a git dir ({:?})",
                canonical.display().to_string(),
            );
        }
        return None;
    }
    Some(canonical)
}

#[cfg(test)]
#[path = "gitdir_tests.rs"]
mod tests;
