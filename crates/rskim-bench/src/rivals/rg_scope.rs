//! Check rg against the ignore scope without changing the native score.

use std::{
    collections::BTreeSet,
    io::{Seek, Write},
    path::Path,
    process::Stdio,
};

use anyhow::{Context, Result, ensure};
use rskim_research::clone::output_with_timeout_capped;

use super::{
    parse::Answer,
    report::RgScopeCheck,
    sandbox::RivalSandbox,
    tasks::{TaskFile, Truth},
};
use crate::scoreboard::golden::RefSite;

const MAX_INPUT_BYTES: usize = 8 * 1024 * 1024;
const GIT_TIMEOUT_SECS: u64 = 10;

/// Use only verified truth paths. `--no-index` also tests tracked paths against
/// the ignore rules, as rg does. Never derive the scope from reported matches.
pub(super) fn ignored_paths<'a>(
    tasks: &'a TaskFile<'_>,
    root: &Path,
    sandbox: &RivalSandbox,
) -> Result<BTreeSet<&'a str>> {
    let mut paths = BTreeSet::new();
    let mut bytes = 0;
    let mut input = tempfile::tempfile_in(sandbox.root())?;
    for task in tasks.tasks() {
        if let Truth::Multi { sites } = task.truth() {
            for site in sites.iter() {
                if paths.insert(site.path.as_str()) {
                    bytes += site.path.len() + 1;
                    ensure!(bytes <= MAX_INPUT_BYTES, "rg scope input exceeds cap");
                    input.write_all(site.path.as_bytes())?;
                    input.write_all(b"\0")?;
                }
            }
        }
    }
    if paths.is_empty() {
        return Ok(paths);
    }
    input.rewind()?;
    let mut command = sandbox.git_command();
    command
        .current_dir(root)
        .args(["check-ignore", "--no-index", "-z", "--stdin"])
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = output_with_timeout_capped(command, "git check-ignore", GIT_TIMEOUT_SECS, bytes)?;
    ensure!(output.cap_hit.is_none(), "rg scope output exceeds cap");
    let text = std::str::from_utf8(&output.stdout).context("invalid rg scope output")?;
    if output.status.code() == Some(1) && text.is_empty() {
        return Ok(BTreeSet::new());
    }
    ensure!(
        output.status.success() && text.ends_with('\0'),
        "invalid rg scope output"
    );
    let mut ignored = BTreeSet::new();
    for path in text.split_terminator('\0') {
        let verified = paths.get(path).context("unexpected rg scope path")?;
        ensure!(ignored.insert(*verified), "duplicate rg scope path");
    }
    Ok(ignored)
}

pub(super) fn check(sites: &[RefSite], answer: &Answer, ignored: &BTreeSet<&str>) -> RgScopeCheck {
    let truth: BTreeSet<_> = sites.iter().map(|s| (s.path.as_str(), s.line)).collect();
    let found: BTreeSet<_> = answer
        .items
        .iter()
        .map(|s| (s.path.as_str(), s.line))
        .collect();
    RgScopeCheck {
        missing: truth
            .difference(&found)
            .filter(|(path, _)| !ignored.contains(path))
            .count(),
        extra: found.difference(&truth).count(),
        excluded: truth
            .into_iter()
            .filter(|(path, _)| ignored.contains(path))
            .map(|(path, line)| (path.to_owned(), line))
            .collect(),
    }
}
