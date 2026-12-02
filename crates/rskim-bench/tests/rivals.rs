#![cfg(all(unix, feature = "rivals"))]

use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
};

use anyhow::{Context, Result};
use rskim_bench::rivals::arms::Arm;
use rskim_bench::rivals::sandbox::{CloneGuard, DEFAULT_CORPUS_DIR, RivalSandbox};
use rskim_bench::rivals::tasks::TaskFile;
use rskim_bench::scoreboard::corpus::load_corpora;
use rskim_bench::scoreboard::golden::load_golden;
use rskim_bench::scoreboard::universe::{GitIsolation, text_universe};

#[path = "rivals/fixture.rs"]
mod fixture;
use fixture::{Fixture, capture, json};

#[path = "rivals/sandbox.rs"]
mod sandbox;
#[path = "rivals/scoring.rs"]
mod scoring;

#[test]
fn run_recovers_its_journal_for_a_fresh_existing_clone() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::new()?;
    let sandbox = RivalSandbox::new()?;
    let specs = load_corpora(&f.path("data/corpora.toml"))?;
    let config = f.path("corpus/skim/.git/config");
    let journal = f.path("corpus/skim.rivals-modes");
    let original = fs::metadata(&config)?.permissions().mode();
    let guard = CloneGuard::enter(&f.path("corpus"), &specs[0], &sandbox)?;
    let protected = fs::metadata(&config)?.permissions();
    assert_ne!(protected.mode(), original);
    // Drop retains the real journal. Reapply one protected mode to model a crash.
    drop(guard);
    assert!(journal.is_file());
    fs::set_permissions(&config, protected)?;
    f.skim("", "exit 99")?;
    let output = capture(f.cli("skim"))?;
    let mode_after = fs::metadata(&config)?.permissions().mode();
    fs::set_permissions(&config, fs::Permissions::from_mode(original))?;
    assert_eq!(output.status.code(), Some(2));
    f.no_reports();
    let diagnostic = String::from_utf8(output.stderr)?;
    assert!(
        diagnostic.contains("previous run did not finish; modes restored and clone verified"),
        "{diagnostic}; mode before: {original:o}; mode after: {mode_after:o}"
    );
    assert!(!journal.exists());
    assert_eq!(mode_after, original);
    Ok(())
}

#[test]
fn run_rejects_a_wrong_lookup_line_before_protecting_the_clone() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::new()?;
    let golden_path = "data/golden/skim.toml";
    let golden = fs::read_to_string(f.path(golden_path))?;
    let wrong = golden.replacen(
        "path = 'a.rs', line = 1, first_line = 1, end_line = 1 }",
        "path = 'a.rs', line = 2, first_line = 2, end_line = 2 }",
        1,
    );
    assert_ne!(wrong, golden, "lookup fixture span did not change");
    f.write(golden_path, wrong)?;
    let calls = f.path("skim.calls");
    let log = calls.display().to_string().replace('\'', "'\\''");
    f.skim(
        &format!("printf 'VERSION\\n' >> '{log}'"),
        &format!("printf 'TRIAL\\n' >> '{log}'\nexit 99"),
    )?;
    let config = f.path("corpus/skim/.git/config");
    let original = fs::metadata(&config)?.permissions().mode();

    let output = capture(f.cli("skim"))?;

    let diagnostic = String::from_utf8(output.stderr)?;
    assert_eq!(output.status.code(), Some(2), "{diagnostic}");
    assert!(
        diagnostic.contains("name line does not hold query"),
        "{diagnostic}"
    );
    f.no_reports();
    assert!(!f.path("corpus/skim.rivals-modes").try_exists()?);
    assert_eq!(fs::metadata(&config)?.permissions().mode(), original);
    assert_eq!(fs::read_to_string(calls)?, "VERSION\n");
    Ok(())
}

#[test]
fn run_scores_the_verified_skim_copy_after_original_changes() -> Result<()> {
    let f = Fixture::new()?;
    let source = f.path("skim");
    let sha = f.skim(
        &format!("printf 'replacement\\n' > '{}'", source.display()),
        "for query; do :; done\nprintf 'skim search: no match for \"%s\" (2 files searched, 0 left out)\\n' \"$query\" >&2\nexit 1",
    )?;
    let output = capture(f.cli("skim"))?;
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(fs::read_to_string(&source)?, "replacement\n");
    let value = json(&f.path("out/rivals.json"))?;
    let arms = &value["arms"];
    assert_eq!(arms["skim"]["binary_sha256"], sha);
    assert_eq!(arms["skim"]["version_line"], "skim 0.1.0 fixture");
    assert_eq!(arms["skim"]["arm_errors"], 0);
    assert!(arms["skim"].get("archive_sha256").is_none());
    for name in ["rg", "ast-grep", "probe"] {
        assert_eq!(arms[name]["status"], "not run");
    }
    let rows = value["rows"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("missing rows"))?;
    assert_eq!(rows.len(), 25);
    let lookups: Vec<_> = rows.iter().filter(|row| row["class"] == "lookup").collect();
    assert_eq!(lookups.len(), 13);
    assert!(
        lookups
            .iter()
            .all(|row| row["scores"]["metrics"]["line recall"]["mean"] == 0.0)
    );

    let held_out: Vec<_> = rows
        .iter()
        .filter(|row| row["split"] == "held-out")
        .collect();
    assert_eq!(held_out.len(), 7, "held-out rows");
    for (class, count) in [
        ("lookup", 3),
        ("multi-location", 2),
        ("clash", 1),
        ("no-answer", 1),
    ] {
        assert_eq!(
            held_out.iter().filter(|row| row["class"] == class).count(),
            count,
            "held-out {class} rows"
        );
    }
    assert_eq!(value["held_out"]["lookup"]["skim"]["n"], 3);

    let no_answers: Vec<_> = rows
        .iter()
        .filter(|row| row["class"] == "no-answer")
        .collect();
    assert_eq!(no_answers.len(), 5);
    for row in no_answers {
        assert_eq!(
            row["scores"]["metrics"]["correctly empty"]["mean"], 1.0,
            "no-answer query {}",
            row["query"]
        );
    }
    Ok(())
}

#[test]
fn run_scores_fff_on_lookup_and_multi_only() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let f = Fixture::new()?;
    let pins = f.fff()?;
    let config = f.path("corpus/skim/.git/config");
    let original_mode = fs::metadata(&config)?.permissions().mode();

    f.run_pinned(&pins, &[Arm::Fff])?;

    let report = json(&f.path("out/rivals.json"))?;
    assert_eq!(report["arms"]["fff"]["status"], "run");
    assert_eq!(report["arms"]["fff"]["arm_errors"], 0, "{}", report["rows"]);
    let expected = [
        ["held-out", "lookup", "held_lookup_1"],
        ["held-out", "lookup", "held_lookup_2"],
        ["held-out", "lookup", "held_lookup_3"],
        ["held-out", "multi-location", "held_multi_1"],
        ["held-out", "multi-location", "held_multi_2"],
        ["seen", "lookup", "lookup_1"],
        ["seen", "lookup", "lookup_10"],
        ["seen", "lookup", "lookup_2"],
        ["seen", "lookup", "lookup_3"],
        ["seen", "lookup", "lookup_4"],
        ["seen", "lookup", "lookup_5"],
        ["seen", "lookup", "lookup_6"],
        ["seen", "lookup", "lookup_7"],
        ["seen", "lookup", "lookup_8"],
        ["seen", "lookup", "lookup_9"],
        ["seen", "multi-location", "multi_1"],
        ["seen", "multi-location", "multi_2"],
        ["seen", "multi-location", "multi_3"],
    ];
    for field in ["rows", "latency_info"] {
        let rows = report[field]
            .as_array()
            .with_context(|| format!("missing {field} array"))?;
        let cases: Vec<_> = rows
            .iter()
            .map(|row| {
                assert_eq!(row["arm"], "fff");
                assert_eq!(row["corpus"], "skim");
                ["split", "class", "query"].map(|key| row[key].as_str().unwrap_or_default())
            })
            .collect();
        assert_eq!(cases, expected, "{field}");
    }
    for row in report["rows"].as_array().context("missing rows array")? {
        let metric = if row["class"] == "lookup" {
            "line recall"
        } else {
            "all sites line recall"
        };
        assert_eq!(row["scores"]["metrics"][metric]["mean"], 1.0, "{row}");
    }
    for split in ["seen", "held_out"] {
        for class in ["clash", "no-answer"] {
            assert_eq!(report[split][class]["fff"]["note"], "not supported");
        }
    }
    let markdown = fs::read_to_string(f.path("out/rivals.md"))?;
    assert_eq!(
        markdown
            .lines()
            .filter(|line| *line == "| fff | not supported (n 0) | 0 | (n 0) |")
            .count(),
        4
    );
    assert!(!f.path("corpus/skim.rivals-modes").try_exists()?);
    assert_eq!(fs::metadata(config)?.permissions().mode(), original_mode);
    Ok(())
}

#[test]
fn pinned_tools_reject_changed_hashes_and_versions() -> Result<()> {
    let f = Fixture::new()?;
    let hash = f.script("tools/rg/rg", "ripgrep fixture", "", "exit 1")?;
    for (hash, version, reason) in [
        ("0".repeat(64), "ripgrep fixture", "binary SHA-256 mismatch"),
        (hash, "ripgrep other", "version line mismatch"),
    ] {
        let pins = f.pin_rg(&hash, version)?;
        f.write("out/rivals.json", "stale")?;
        f.write("out/rivals.md", "stale")?;
        let result = f.run_pinned(&pins, &[Arm::Rg]);
        assert!(result.is_err(), "expected {reason}");
        assert!(
            format!(
                "{:#}",
                result.err().ok_or_else(|| anyhow::anyhow!("no error"))?
            )
            .contains(reason)
        );
        f.no_reports();
    }
    Ok(())
}

#[test]
fn report_cleanup_and_publication_stay_outside_the_corpus_store() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let store = dir.path().join("corpus");
    let clone = store.join("skim");
    fs::create_dir_all(&clone)?;
    fs::write(clone.join("rivals.json"), "corpus content")?;
    let alias = dir.path().join("alias");
    std::os::unix::fs::symlink(&clone, &alias)?;
    for out in [alias.clone(), alias.join("new/report")] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rivals"));
        cmd.args(["run", "--arms", "rg", "--corpus-dir"])
            .arg(&store)
            .arg("--out")
            .arg(&out)
            .arg("--tools-dir")
            .arg(dir.path())
            .arg("--data-dir")
            .arg(dir.path())
            .arg("--skim-bin")
            .arg(dir.path().join("unused"));
        let result = capture(cmd)?;
        assert_eq!(
            fs::read_to_string(clone.join("rivals.json"))
                .ok()
                .as_deref(),
            Some("corpus content")
        );
        assert_eq!(result.status.code(), Some(2));
        assert_eq!(
            String::from_utf8(result.stderr)?,
            "rivals: report directory must be outside the corpus store\n"
        );
        assert!(!clone.join("new").exists());
    }
    Ok(())
}

#[test]
fn run_refuses_a_missing_arm_and_clears_previous_reports() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let out = dir.path().join("out");
    fs::create_dir(&out)?;
    for name in ["rivals.json", "rivals.md"] {
        fs::write(out.join(name), "previous report")?;
    }
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_rivals"));
    cmd.args(["run", "--arms", "rg", "--out"])
        .arg(&out)
        .arg("--skim-bin")
        .arg(dir.path().join("unused-skim"))
        .arg("--tools-dir")
        .arg(dir.path())
        .arg("--data-dir")
        .arg(dir.path())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = rskim_research::clone::output_with_timeout_capped(cmd, "rivals run", 10, 65536)?;
    assert_eq!(output.status.code(), Some(2));
    let diagnostic = String::from_utf8(output.stderr)?;
    assert!(
        diagnostic.contains("arm binary missing or not a bounded regular file"),
        "{diagnostic}"
    );
    assert!(!out.join("rivals.json").exists());
    assert!(!out.join("rivals.md").exists());
    Ok(())
}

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
