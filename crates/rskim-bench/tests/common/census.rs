use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, ensure};
use rskim_bench::scoreboard::corpus::{CorpusSpec, DEFAULT_CORPUS_DIR, load_corpora};
use rskim_bench::scoreboard::universe::GitIsolation;
use rskim_research::clone::output_with_timeout_capped;

pub const PARSE_CAP: usize = 1024 * 1024; // Graph per-file parse cap.
const MAX_BLOB: usize = 16 * 1024 * 1024; // Allows evidence for excluded blobs.

pub fn git(root: &Path, isolation: &GitIsolation, args: &[&str]) -> Result<String> {
    let mut cmd = Command::new("git");
    isolation.apply(&mut cmd);
    cmd.current_dir(root)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = output_with_timeout_capped(cmd, "census git", 120, MAX_BLOB)?;
    ensure!(
        output.cap_hit.is_none(),
        "git {args:?}: output exceeded {MAX_BLOB} bytes"
    );
    ensure!(output.status.success(), "git {args:?}: {}", output.status);
    Ok(String::from_utf8(output.stdout)?)
}

fn clean(root: &Path, isolation: &GitIsolation, spec: &CorpusSpec) -> Result<bool> {
    Ok(
        git(root, isolation, &["rev-parse", "HEAD"])?.trim() == spec.commit
            && git(
                root,
                isolation,
                &["status", "--porcelain", "--untracked-files=all"],
            )?
            .is_empty(),
    )
}

pub fn run(
    manifest: &Path,
    census: impl Fn(&Path, &GitIsolation, &CorpusSpec) -> Result<()>,
) -> Result<()> {
    let workspace = manifest.join("../..");
    let isolation_home = tempfile::tempdir()?;
    let isolation = GitIsolation::new(isolation_home.path());
    let corpora = load_corpora(&manifest.join("scoreboard/corpora.toml"))?;
    ensure!(corpora.len() == 4, "the census requires four pins");
    let roots: Vec<_> = corpora
        .iter()
        .map(|spec| workspace.join(DEFAULT_CORPUS_DIR).join(&spec.name))
        .collect();
    // The operator may restore a changed pin and retry the full run once.
    // Always check the pins again, including when census extraction fails.
    for (spec, root) in corpora.iter().zip(&roots) {
        ensure!(
            clean(root, &isolation, spec)?,
            "pre-check: {} changed",
            spec.name
        );
        println!("PIN_BEFORE\t{}\t{}\tclean", spec.name, spec.commit);
    }
    let result = corpora
        .iter()
        .zip(&roots)
        .try_for_each(|(spec, root)| census(root, &isolation, spec));
    let post_check = corpora.iter().zip(&roots).try_for_each(|(spec, root)| {
        ensure!(clean(root, &isolation, spec)?, "{} changed", spec.name);
        println!("PIN_AFTER\t{}\t{}\tclean", spec.name, spec.commit);
        Ok(())
    });
    finish_census(result, post_check)
}

pub fn finish_census(result: Result<()>, post_check: Result<()>) -> Result<()> {
    let post_check = post_check.context("post-check failed; discard this run");
    match (result, post_check) {
        (Err(census), Err(post)) => Err(post.context(format!("census failed: {census:#}"))),
        (result, post_check) => post_check.and(result),
    }
}
