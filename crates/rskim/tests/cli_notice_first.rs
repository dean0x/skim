//! The view notice comes BEFORE the view when stdout and stderr share one sink.
//!
//! An agent harness can join both streams in write order and show only the
//! start of a large output: Claude Code keeps the first 2 KB of a Bash output
//! of about 30 KB or more. A notice written after the view then falls in the
//! hidden tail, and the reader takes a transformed view for the raw file.
//!
//! Each test runs skim twice:
//! - once with fd 1 and fd 2 on the SAME file, which records the write order;
//! - once with the two streams captured apart.
//!
//! It then requires `joined == stderr + stdout` exactly. That one equality pins
//! three facts: the notice is first, the view after it is byte-identical to
//! the stdout of the plain run, and no second notice line was added.

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use tempfile::TempDir;
mod common;

/// The 2 KB preview that Claude Code shows of a large Bash output.
const PREVIEW_BYTES: usize = 2048;

fn base_command(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Command {
    let mut cmd = Command::new(common::skim_bin());
    cmd.current_dir(dir)
        .args(args)
        .env("SKIM_DISABLE_ANALYTICS", "1")
        .env("NO_COLOR", "1")
        .env("SKIM_CACHE_DIR", dir.join(".skim-cache"))
        .env_remove("SKIM_REWRITTEN_FROM")
        .env_remove("SKIM_PASSTHROUGH")
        .env_remove("SKIM_DEBUG")
        .stdin(Stdio::null());
    for (key, value) in envs {
        cmd.env(key, value);
    }
    cmd
}

/// The joined output, the stdout and the stderr of the same invocation.
struct Runs {
    joined: String,
    stdout: String,
    stderr: String,
}

fn run_both_ways(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> Runs {
    let sink_path = dir.join(".joined-output");
    let sink = fs::File::create(&sink_path).expect("create joined sink");
    let status = base_command(dir, args, envs)
        .stdout(sink.try_clone().expect("clone sink"))
        .stderr(sink)
        .status()
        .expect("run skim joined");
    assert!(status.success(), "joined run failed: {status:?}");
    let joined = fs::read_to_string(&sink_path).expect("read joined sink");
    fs::remove_file(&sink_path).expect("remove joined sink");

    let output = base_command(dir, args, envs)
        .output()
        .expect("run skim apart");
    assert!(output.status.success(), "apart run failed: {output:?}");
    Runs {
        joined,
        stdout: String::from_utf8(output.stdout).expect("utf-8 stdout"),
        stderr: String::from_utf8(output.stderr).expect("utf-8 stderr"),
    }
}

/// The notice is the first line, the view follows unchanged, and the notice
/// is one line only.
fn assert_notice_first(runs: &Runs) {
    assert!(
        runs.stderr.starts_with("[skim] "),
        "expected a view notice on stderr, got: {:?}",
        runs.stderr
    );
    assert_eq!(
        runs.stderr.lines().count(),
        1,
        "expected exactly one notice line, got: {:?}",
        runs.stderr
    );
    assert!(
        runs.joined == format!("{}{}", runs.stderr, runs.stdout),
        "joined output is not notice-then-view.\nfirst 300 bytes of joined: {:?}\nstderr: {:?}",
        &runs.joined[..runs.joined.len().min(300)],
        runs.stderr
    );
    let first_line_end = runs.joined.find('\n').expect("a first line");
    assert!(
        first_line_end < PREVIEW_BYTES,
        "the notice is not in the preview"
    );
}

/// Python with dense comments and annotations: pseudo strips enough of it to
/// keep the transformed view past the ADR-001 guard.
fn python_source(functions: usize) -> String {
    (0..functions)
        .map(|i| {
            format!(
                "def handler_{i}(alpha: int, beta: int, gamma: dict[str, list[int]]) -> int:\n    \
                 # internal note {i}: keep the running total small and the order stable\n    \
                 # second internal note {i}: this comment is noise for the reader\n    \
                 total: int = alpha * {i} + beta\n    \
                 return total\n\n"
            )
        })
        .collect()
}

/// Rust with bodies: the default structure view differs from the raw file.
fn rust_source(functions: usize) -> String {
    (0..functions)
        .map(|i| {
            format!(
                "/// Handler {i}.\npub fn handler_{i}(alpha: u64, beta: u64) -> u64 {{\n    \
                 let total = alpha.wrapping_mul({i}) + beta;\n    \
                 total.rotate_left(3)\n}}\n\n"
            )
        })
        .collect()
}

#[test]
fn hook_rewritten_cat_of_a_large_file_puts_the_notice_first() {
    let dir = TempDir::new().unwrap();
    let source = python_source(400);
    assert!(source.len() > 30_000, "fixture must model a large read");
    fs::write(dir.path().join("big.py"), source).unwrap();

    // The hook rewrites `cat big.py` to `skim big.py --mode=pseudo`.
    let runs = run_both_ways(
        dir.path(),
        &["big.py", "--mode=pseudo"],
        &[("SKIM_REWRITTEN_FROM", "cat")],
    );
    assert!(
        runs.stdout.len() > 30_000,
        "the view must be large enough for a harness to cut it: {} bytes",
        runs.stdout.len()
    );
    assert!(runs.stderr.starts_with("[skim] transformed view (cat"));
    assert_notice_first(&runs);
}

#[test]
fn direct_read_over_the_default_bound_puts_the_notice_first() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("big.rs"), rust_source(900)).unwrap();

    let runs = run_both_ways(dir.path(), &["big.rs"], &[]);
    assert!(
        runs.stderr.contains("29000-character output limit"),
        "expected the default bound notice, got: {:?}",
        runs.stderr
    );
    assert_notice_first(&runs);
}

#[test]
fn small_direct_read_keeps_one_notice_line_first() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("small.rs"), rust_source(12)).unwrap();

    let runs = run_both_ways(dir.path(), &["small.rs"], &[]);
    assert_notice_first(&runs);
}

#[test]
fn symbol_read_puts_the_notice_first() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("lib.rs"), rust_source(50)).unwrap();

    let runs = run_both_ways(dir.path(), &["lib.rs", "--symbol", "handler_7"], &[]);
    assert!(runs.stdout.contains("pub fn handler_7("));
    assert_notice_first(&runs);
}

#[test]
fn bounded_directory_run_puts_the_run_notice_first() {
    let dir = TempDir::new().unwrap();
    let src = dir.path().join("src");
    fs::create_dir(&src).unwrap();
    for name in ["a.rs", "b.rs", "c.rs"] {
        fs::write(src.join(name), rust_source(300)).unwrap();
    }

    let runs = run_both_ways(dir.path(), &["src"], &[]);
    assert!(
        runs.stderr.contains("covers the whole output of the run"),
        "expected the run notice, got: {:?}",
        runs.stderr
    );
    assert_notice_first(&runs);
}

#[test]
fn unbounded_file_list_puts_the_aggregate_notice_first() {
    let dir = TempDir::new().unwrap();
    for name in ["a.rs", "b.rs"] {
        fs::write(dir.path().join(name), rust_source(250)).unwrap();
    }

    // A typed mode has no default bound, so the aggregate notice path serves.
    let runs = run_both_ways(dir.path(), &["a.rs", "b.rs", "--mode=structure"], &[]);
    assert!(
        runs.stdout.len() > 30_000,
        "the run must be large enough for a harness to cut it: {} bytes",
        runs.stdout.len()
    );
    assert_notice_first(&runs);
}
