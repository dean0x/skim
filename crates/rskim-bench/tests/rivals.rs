#![cfg(all(unix, feature = "rivals"))]

use std::path::Path;

use anyhow::Result;
use rskim_bench::rivals::sandbox::{CloneGuard, DEFAULT_CORPUS_DIR, RivalSandbox};
use rskim_bench::rivals::tasks::TaskFile;
use rskim_bench::scoreboard::corpus::load_corpora;
use rskim_bench::scoreboard::golden::load_golden;
use rskim_bench::scoreboard::universe::{GitIsolation, text_universe};

#[test]
#[ignore = "materializes the four pinned rivals clones; use the shared heavy-test lock"]
fn real_task_integrity_at_pins() -> Result<()> {
    let bench = Path::new(env!("CARGO_MANIFEST_DIR"));
    let scoreboard = bench.join("scoreboard");
    let clones = bench.join("../..").join(DEFAULT_CORPUS_DIR);
    let sandbox = RivalSandbox::new()?;
    let git = GitIsolation::new(sandbox.root().join("home"));
    for spec in load_corpora(&scoreboard.join("corpora.toml"))? {
        let file = format!("{}.toml", spec.name);
        let golden = load_golden(&scoreboard.join("golden").join(&file))?;
        let tasks = TaskFile::load(&scoreboard.join("rivals/tasks").join(file), &spec, &golden)?;
        tasks.check_counts(&spec.name)?;
        let clone = CloneGuard::enter(&clones, &spec, &sandbox)?;
        let result = text_universe(clone.root(), &git).and_then(|universe| tasks.verify(&universe));
        clone.finish()?;
        result?;
    }
    Ok(())
}
