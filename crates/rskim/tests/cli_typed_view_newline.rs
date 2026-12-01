//! Every transformed view that is not empty ends with one newline (#661).
//!
//! #646 terminated the default views. A typed `--mode=signatures` or
//! `--mode=types` read still ended on the last declaration, so the next
//! run, the next file or the stderr notice joined that line. A raw fallback
//! keeps the source bytes, and an empty view stays empty.
mod common;

use std::fs;
use std::path::Path;
use tempfile::TempDir;

const MODES: [&str; 2] = ["--mode=signatures", "--mode=types"];
const BOUNDS: [&[&str]; 2] = [&[], &["--max-lines", "3"]];

/// A Rust file with types and functions, large enough that the guard keeps
/// the typed view. The source ends with a newline, as most files do.
fn source(tag: &str) -> String {
    let mut text = format!("pub struct {tag}Config {{\n    pub value: usize,\n}}\n");
    for i in 0..6 {
        text.push_str(&format!(
            "pub fn {tag}_function_{i}(first: usize, second: usize) -> usize {{\n    let sum = first + second;\n    let doubled = sum * 2;\n    doubled + {i}\n}}\n"
        ));
    }
    text
}

fn fixture() -> TempDir {
    let home = TempDir::new().unwrap();
    fs::create_dir(home.path().join("src")).unwrap();
    fs::write(home.path().join("src/alpha.rs"), source("alpha")).unwrap();
    fs::write(home.path().join("src/beta.rs"), source("beta")).unwrap();
    home
}

struct Streams {
    out: String,
    err: String,
}

fn run(home: &Path, args: &[&str], stdin: Option<&str>) -> Streams {
    let mut cmd = common::skim_sandboxed(home);
    cmd.env("PATH", common::hermetic_path())
        .env("SKIM_CACHE_DIR", home.join("cache"))
        .args(args);
    if let Some(text) = stdin {
        cmd.write_stdin(text);
    }
    let output = cmd.output().unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    Streams {
        out: String::from_utf8(output.stdout).unwrap(),
        err: String::from_utf8(output.stderr).unwrap(),
    }
}

fn assert_one_final_newline(view: &Streams, what: &str) {
    assert!(
        view.out.ends_with('\n') && !view.out.ends_with("\n\n"),
        "{what}: stdout must end with one newline: {:?}",
        view.out
    );
    assert!(view.err.starts_with("[skim] "), "{what}: {:?}", view.err);
}

/// Each declaration of `view` is on its own line.
fn declaration_lines(view: &str) -> usize {
    view.lines()
        .filter(|line| line.starts_with("pub fn ") || line.starts_with("pub struct "))
        .inspect(|line| assert_eq!(line.matches("pub ").count(), 1, "joined: {line}"))
        .count()
}

#[test]
fn typed_views_end_with_one_newline_for_a_file_a_list_and_a_directory() {
    let home = fixture();
    for mode in MODES {
        for bound in BOUNDS {
            for inputs in [
                &["src/alpha.rs"][..],
                &["src/alpha.rs", "src/beta.rs"],
                &["src"],
            ] {
                let mut args = inputs.to_vec();
                args.push(mode);
                args.extend_from_slice(bound);
                let what = args.join(" ");
                let cold = run(home.path(), &args, None);
                assert_one_final_newline(&cold, &what);
                assert!(!cold.out.contains("\n\n\n"), "{what}: {:?}", cold.out);
                let warm = run(home.path(), &args, None);
                assert_eq!(warm.out, cold.out, "{what}: warm cache");
                assert_eq!(warm.err, cold.err, "{what}: warm cache");
            }
        }
    }
}

#[test]
fn two_typed_reads_in_a_row_keep_each_declaration_on_its_own_line() {
    let home = fixture();
    for mode in MODES {
        let alpha = run(home.path(), &["src/alpha.rs", mode, "--no-cache"], None);
        let beta = run(home.path(), &["src/beta.rs", mode, "--no-cache"], None);
        let joined = format!("{}{}", alpha.out, beta.out);
        assert_eq!(
            declaration_lines(&joined),
            declaration_lines(&alpha.out) + declaration_lines(&beta.out),
            "{mode}: {joined:?}"
        );
        assert!(declaration_lines(&alpha.out) > 0, "{mode}: {:?}", alpha.out);
    }
}

#[test]
fn a_typed_list_separates_files_as_a_structure_list_does() {
    let home = fixture();
    let view = run(
        home.path(),
        &[
            "src/alpha.rs",
            "src/beta.rs",
            "--mode=signatures",
            "--no-cache",
        ],
        None,
    );
    let beta_header = view.out.find("// src/beta.rs\n").expect("beta header");
    assert!(
        view.out[..beta_header].ends_with("\n\n"),
        "one blank line before the next header: {:?}",
        view.out
    );
}

#[test]
fn typed_stdin_and_line_numbers_end_with_one_newline() {
    let home = fixture();
    let text = source("gamma");
    for mode in MODES {
        for bound in BOUNDS {
            for numbers in [&[][..], &["-n"]] {
                let mut args = vec!["-", mode, "--language=rust"];
                args.extend_from_slice(bound);
                args.extend_from_slice(numbers);
                assert_one_final_newline(&run(home.path(), &args, Some(&text)), &args.join(" "));
                args[0] = "src/alpha.rs";
                args.retain(|arg| *arg != "--language=rust");
                assert_one_final_newline(&run(home.path(), &args, None), &args.join(" "));
            }
        }
    }
}

#[test]
fn an_empty_typed_view_stays_empty() {
    let home = TempDir::new().unwrap();
    let mut text = String::from("const A: u32 = 1;\n");
    for i in 0..30 {
        text.push_str(&format!("// comment line {i}\n"));
    }
    fs::write(home.path().join("constants.rs"), &text).unwrap();
    let view = run(
        home.path(),
        &["constants.rs", "--mode=signatures", "--no-cache"],
        None,
    );
    assert_eq!(view.out, "");
}

#[test]
fn a_raw_fallback_keeps_the_source_bytes() {
    let home = TempDir::new().unwrap();
    let text = "fn tiny() {}";
    fs::write(home.path().join("tiny.rs"), text).unwrap();
    for mode in MODES {
        let view = run(home.path(), &["tiny.rs", mode, "--no-cache"], None);
        assert_eq!(view.out, text, "{mode}");
        assert_eq!(view.err, "", "{mode}");
    }
}

/// The served token count that `--show-stats` prints after the arrow.
fn served_tokens(stderr: &str) -> usize {
    let after = stderr
        .split_once('\u{2192}')
        .unwrap_or_else(|| panic!("no stats line: {stderr:?}"))
        .1
        .trim_start();
    let digits: String = after
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == ',')
        .filter(char::is_ascii_digit)
        .collect();
    digits.parse().unwrap()
}

/// The added newline is in the `--tokens N` count (ADR-016). Below the
/// smallest view, the marker line alone is the documented floor and can
/// exceed N; every other result fits.
#[test]
fn a_token_budget_counts_the_added_newline() {
    let home = fixture();
    for mode in MODES {
        for budget in 3..=80usize {
            for input in ["src/alpha.rs", "-"] {
                let n = budget.to_string();
                let args = [
                    input,
                    mode,
                    "--tokens",
                    &n,
                    "--show-stats",
                    "--no-cache",
                    "--language=rust",
                ];
                let stdin = (input == "-").then(|| source("gamma"));
                let view = run(home.path(), &args, stdin.as_deref());
                let served = served_tokens(&view.err);
                let marker_only = view.out.lines().count() == 1 && view.out.starts_with("// ...");
                assert!(
                    served <= budget || marker_only,
                    "{args:?}: {served} tokens over the budget: {:?}",
                    view.out
                );
                assert!(view.out.ends_with('\n'), "{args:?}: {:?}", view.out);
            }
        }
    }
}
