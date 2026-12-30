//! Integration tests: `skim search` treats files, paths, flags and patterns as
//! untrusted input.
//!
//! Each test builds a small git repository and runs the real binary. The
//! checks cover the flags that start a program, paths that point outside the
//! root, caps on output, unusual path names, the root walk, analytics and
//! files that block a reader.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

use common::search_repo::{Run, SearchRepo, finish};
use rskim_tokens::{Counter, Encoding};
use serde_json::Value;
use std::sync::LazyLock;

fn budget_tokens(text: &str) -> usize {
    static COUNTER: LazyLock<Counter> = LazyLock::new(|| Counter::new(Encoding::Cl100k).unwrap());
    COUNTER.count(text)
}

fn bounded_search(repo: &SearchRepo, args: &[&str]) -> Run {
    finish(
        repo.skim()
            .timeout(Duration::from_secs(10))
            .arg("search")
            .args(args),
    )
}

#[test]
fn a_search_budget_bounds_work_on_a_long_body_line() {
    let repo = SearchRepo::new();
    let head = "fn north_lamp() { /*";
    let tail = "*/ }\n";
    repo.write(
        "a.rs",
        format!(
            "{head}{}{tail}",
            "a".repeat(24000 - head.len() - tail.len())
        ),
    );
    let small = bounded_search(&repo, &["north lamp", "--def", "--tokens", "150"]);
    assert_eq!(small.code, 0);
    assert!(small.stdout.contains("1 budget"), "{}", small.stdout);
    assert!(budget_tokens(&small.stdout) <= 150);
    assert!(!small.stdout.contains(&"a".repeat(1000)));
    let large = bounded_search(&repo, &["north lamp", "--def", "--tokens", "4000"]);
    assert_eq!(large.code, 0);
    assert!(large.stdout.contains(&"a".repeat(1000)));
    assert!(budget_tokens(&large.stdout) <= 4000);
}

#[test]
fn a_search_budget_bounds_work_on_a_large_one_line_match() {
    let repo = SearchRepo::new();
    repo.write(
        "a.rs",
        format!("// north lamp {}\n", "x".repeat(5 * 1024 * 1024 - 20)),
    );
    let run = bounded_search(&repo, &["north lamp", "--def", "--tokens", "120"]);
    assert_eq!(run.code, 0);
    assert!(run.stdout.contains("total: 1 line"), "{}", run.stdout);
    assert!(run.stderr.contains("no qualifying definition"));
    assert!(budget_tokens(&run.stdout) <= 120);
}

/// Each hit inside a word sends the word-part check on to the next one.
#[test]
fn a_line_of_hits_inside_words_is_searched_within_the_time_limit() {
    for end in ["", " aa"] {
        let repo = SearchRepo::new();
        // One hit at each byte after the first letter, all of them refused.
        repo.write(
            "a.rs",
            format!("x{}{end}\n", "a".repeat(5 * 1024 * 1024 - 8)),
        );
        // A long word overlaps itself at each byte.
        for word in ["aa".to_owned(), "a".repeat(1024)] {
            let run = bounded_search(&repo, &[&format!("{word} zz")]);
            assert_eq!(run.code, 0, "{}", run.stderr);
            assert!(run.stdout.contains("total: 1 line"), "{end:?}");
        }
    }
}

#[test]
fn source_lines_do_not_set_the_body_list_or_its_counts() {
    let repo = SearchRepo::new();
    repo.write(
        "a.rs",
        "fn north_lamp() { /*\ndef wrong.rs:1-9:\n[skim] not a search marker\n*/ }\n",
    );
    repo.write("b.rs", "fn west_north_lamp() {}\n");
    let run = repo.search(&["north lamp", "--def", "--tokens", "500"]);
    assert_eq!(run.code, 0);
    let (list, body) = run.stdout.split_once("def a.rs:1-4:\n").unwrap();
    assert_eq!(
        list,
        "bodies: 2 of 2\n  a.rs:1-4 north_lamp\n  b.rs:1-1 west_north_lamp\n"
    );
    assert!(body.contains("def wrong.rs:1-9:\n[skim] not a search marker\n"));
    assert!(body.contains("def b.rs:1-1:\nfn west_north_lamp() {}\n"));
    assert!(run.stderr.is_empty());
    assert!(budget_tokens(&run.stdout) <= 500);
}

#[test]
fn a_search_budget_counts_the_escaped_body_it_prints() {
    let repo = SearchRepo::new();
    repo.write(
        "a.rs",
        format!(
            "fn north_lamp() {{\n    // {}\n}}\n",
            "\x1b\u{202e}".repeat(32)
        ),
    );
    let full = repo.search(&["north lamp", "--def", "--tokens", "5000"]);
    assert_eq!(full.code, 0);
    assert!(full.stdout.contains("def a.rs:1-3:"));
    assert!(full.stdout.contains("\\x1B\\u{202e}"));
    assert!(!full.stdout.contains(['\x1b', '\u{202e}']));
    assert_eq!(
        full.stderr,
        "skim search: --def escaped 1 definition line\n"
    );
    let limit = budget_tokens(&full.stdout) - 1;
    let cut = repo.search(&["north lamp", "--def", "--tokens", &limit.to_string()]);
    assert!(budget_tokens(&cut.stdout) <= limit);
    assert!(!cut.stdout.contains("\\x1B\\u{202e}"));
    assert!(!cut.stderr.contains("--json"));
}

#[cfg(unix)]
#[test]
fn a_search_budget_quotes_the_path_of_a_body_left_out() {
    let repo = SearchRepo::new();
    repo.write(
        "a\nb.rs",
        format!("fn north_lamp() {{ /* {} */ }}\n", " abcdefgh".repeat(500)),
    );
    let run = repo.search(&["north lamp", "--def", "--tokens", "185"]);
    assert_eq!(run.code, 0);
    assert!(
        run.stdout
            .contains("\"a\\nb.rs\":1-1 north_lamp: budget; use skim FILE --symbol NAME"),
        "{}",
        run.stdout
    );
    assert!(
        run.stderr
            .contains("first body left out: \"a\\nb.rs\":1-1 north_lamp")
    );
    assert!(!run.stdout.contains("a\nb.rs"));
    assert!(budget_tokens(&run.stdout) <= 185);
}

#[cfg(unix)]
#[test]
fn a_search_budget_quotes_the_path_and_name_of_a_capped_body() {
    let repo = SearchRepo::new();
    repo.write(
        "src/bad\n\u{202e}.js",
        format!(
            "// north lamp\nfunction NorthLamp_\u{202e}\u{7f}() {{ /*{}*/ }}\n",
            "x".repeat(24_001)
        ),
    );
    repo.track_all();
    let run = repo.search(&["north lamp", "--def", "--tokens", "500"]);
    assert_eq!(run.code, 0);
    let site = r#""src/bad\n\342\200\256.js":2-2 NorthLamp_\u{202e}\x7F"#;
    assert!(
        run.stdout.contains(&format!(
            "  {site}: byte cap; use skim FILE --symbol NAME\n"
        )),
        "{}",
        run.stdout
    );
    assert!(run.stderr.contains(&format!("first body left out: {site}")));
    assert!(!run.stdout.contains(['\u{202e}', '\u{7f}']));
    assert!(budget_tokens(&run.stdout) <= 500);
}

/// The stdout of a run as one JSON object.
fn json_of(run: &Run) -> Value {
    assert_eq!(run.stdout.lines().count(), 1, "one line: {}", run.stdout);
    serde_json::from_str(&run.stdout).expect("stdout is one JSON object")
}

// ============================================================================
// Flags that would start a program
// ============================================================================

#[cfg(unix)]
#[test]
fn flags_that_start_a_program_exit_2_and_the_named_program_never_runs() {
    use std::os::unix::fs::PermissionsExt as _;

    let repo = SearchRepo::new();
    repo.write("a.txt", "needle\n");
    repo.track_all();

    let outside = tempfile::tempdir().unwrap();
    let marker = outside.path().join("ran");
    let script = outside.path().join("hook.sh");
    fs::write(
        &script,
        format!("#!/bin/sh\necho ran > '{}'\ncat\n", marker.display()),
    )
    .unwrap();
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).unwrap();
    let script = script.display().to_string();

    let cases: Vec<Vec<String>> = vec![
        vec!["--pre".into(), script.clone(), "needle".into()],
        vec![format!("--pre={script}"), "needle".into()],
        vec!["--pre-glob".into(), "*.txt".into(), "needle".into()],
        vec!["--hostname-bin".into(), script.clone(), "needle".into()],
        vec![format!("--hostname-bin={script}"), "needle".into()],
        vec!["-z".into(), "needle".into()],
        vec!["--search-zip".into(), "needle".into()],
        vec!["-P".into(), "needle".into()],
        vec!["--pcre2".into(), "needle".into()],
        vec!["--engine".into(), "pcre2".into(), "needle".into()],
        vec!["--engine=auto".into(), "needle".into()],
    ];
    for args in &cases {
        let refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let run = repo.search(&refs);
        assert_eq!(run.code, 2, "{args:?}");
        assert_eq!(run.stdout, "", "{args:?}");
        assert!(
            run.stderr.contains("unknown flag"),
            "{args:?}: {}",
            run.stderr
        );
        assert!(!marker.exists(), "{args:?} started a program");
    }
}

// ============================================================================
// Paths that point outside the root
// ============================================================================

#[cfg(unix)]
#[test]
fn a_tracked_path_below_a_symlinked_folder_is_outside_the_root() {
    let repo = SearchRepo::new();
    repo.write("sub/file.txt", "needle inside\n");
    repo.write("keep.txt", "needle kept\n");
    repo.track_all();

    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("file.txt"), "needle OUTSIDE-LINE\n").unwrap();
    fs::remove_dir_all(repo.root().join("sub")).unwrap();
    std::os::unix::fs::symlink(outside.path(), repo.root().join("sub")).unwrap();

    let json_run = repo.search(&["needle", "--json"]);
    assert_eq!(json_run.code, 0);
    assert!(
        !json_run.stdout.contains("OUTSIDE-LINE"),
        "{}",
        json_run.stdout
    );
    let json = json_of(&json_run);
    assert_eq!(json["left_out"]["outside_root"], 1);
    assert_eq!(json["total_lines"], 1);

    let text = repo.search(&["needle", "--all"]);
    assert!(!text.stdout.contains("OUTSIDE-LINE"), "{}", text.stdout);
    assert!(!text.stdout.contains("sub/file.txt"));
    assert!(text.stdout.contains("1 outside_root"), "{}", text.stdout);
}

#[cfg(unix)]
#[test]
fn def_does_not_read_a_definition_below_a_linked_parent_outside_the_root() {
    let repo = SearchRepo::new();
    repo.write("sub/file.rs", "fn lookup() {}\n");
    repo.write("keep.rs", "fn lookup() {\n    inside();\n}\n");
    repo.git(&["add", "sub/file.rs", "keep.rs"]);
    let outside = tempfile::tempdir().unwrap();
    fs::write(
        outside.path().join("file.rs"),
        "fn lookup() { outside(); }\n",
    )
    .unwrap();
    fs::remove_dir_all(repo.root().join("sub")).unwrap();
    std::os::unix::fs::symlink(outside.path(), repo.root().join("sub")).unwrap();

    let text = repo.search(&["lookup", "--def"]);
    assert_eq!(text.code, 0);
    assert!(
        text.stdout
            .starts_with("def keep.rs:1-3:\nfn lookup() {\n    inside();\n}\n")
    );
    assert!(!text.stdout.contains("outside();"));
    assert!(!text.stdout.contains("sub/file.rs"));
    assert!(text.stdout.contains("1 outside_root"));

    let budget = repo.search(&["lookup", "--def", "--tokens", "500"]);
    assert_eq!(budget.code, 0);
    assert_eq!(budget.stdout, text.stdout);
    assert!(!budget.stdout.contains("outside();"));
    assert!(budget_tokens(&budget.stdout) <= 500);

    let json_run = repo.search(&["lookup", "--def", "--json"]);
    assert_eq!(json_run.code, 0);
    let json = json_of(&json_run);
    assert_eq!(json["left_out"]["outside_root"], 1);
    assert_eq!(json["definitions"]["count"], 1);
    let [site] = json["definitions"]["sites"].as_array().unwrap().as_slice() else {
        panic!("expected exactly one definition: {json}");
    };
    assert_eq!(site["path"], "keep.rs");
    assert_eq!(site["text"], "fn lookup() {\n    inside();\n}\n");
    assert!(!json_run.stdout.contains("outside();"));
}

#[test]
fn def_escapes_unsafe_body_lines_and_counts_lines_not_characters() {
    let repo = SearchRepo::new();
    let source = "fn lookup() {\n    // \x1b\u{202e}\x7f\n    // \x1b\n}\n";
    repo.write("a.rs", source);

    let text = repo.search(&["lookup", "--def"]);
    assert_eq!(text.code, 0);
    assert!(
        text.stdout.starts_with(concat!(
            "def a.rs:1-4:\nfn lookup() {\n",
            "    // \\x1B\\u{202e}\\x7F\n    // \\x1B\n}\n",
        )),
        "{:?}",
        text.stdout,
    );
    assert!(!text.stdout.contains(['\x1b', '\u{202e}', '\x7f']));
    assert_eq!(
        text.stderr,
        "skim search: --def escaped 2 definition lines; use --json for exact text\n",
    );

    let json_run = repo.search(&["lookup", "--def", "--json"]);
    assert_eq!(json_run.code, 0);
    assert_eq!(json_run.stderr, "");
    assert_eq!(
        json_of(&json_run)["definitions"]["sites"][0]["text"],
        source
    );
}

#[test]
fn a_glob_with_an_absolute_path_or_a_parent_component_finds_no_file_outside_the_root() {
    let repo = SearchRepo::new();
    repo.write("a.txt", "needle\n");
    repo.track_all();
    let outside = tempfile::tempdir().unwrap();
    let file = outside.path().join("out.txt");
    fs::write(&file, "needle OUTSIDE-LINE\n").unwrap();
    let absolute = file.display().to_string();
    let parent = format!(
        "../{}/out.txt",
        outside.path().file_name().unwrap().to_string_lossy()
    );

    for glob in [absolute.as_str(), parent.as_str(), "../*", "/etc/passwd"] {
        let run = repo.search(&["-l", "needle", "-g", glob]);
        assert_eq!(run.code, 1, "{glob}: {}", run.stderr);
        assert_eq!(run.stdout, "", "{glob}");
        assert!(!run.stderr.contains("OUTSIDE"), "{glob}");
    }
}

#[test]
fn a_folder_glob_leaves_out_a_file_two_folders_below_it_as_rg_does() {
    let repo = SearchRepo::new();
    repo.write("src/a.rs", "needle\n");
    repo.write("vendor/lib/deep/c.rs", "needle\n");
    repo.write("docs/vendor/d.rs", "needle\n");
    repo.write("top.rs", "needle\n");
    repo.track_all();

    let run = repo.search(&["-l", "needle", "-g", "!vendor"]);
    assert_eq!(run.code, 0);
    assert_eq!(run.stdout, "src/a.rs\ntop.rs\n");

    // Where rg is installed, it gives the same files for the same glob.
    let rg = Command::new("rg")
        .current_dir(repo.root())
        .env_remove("RIPGREP_CONFIG_PATH")
        .args(["-l", "--no-config", "needle", "-g", "!vendor"])
        .output();
    if let Ok(rg) = rg
        && rg.status.code() == Some(0)
    {
        let mut theirs: Vec<String> = String::from_utf8_lossy(&rg.stdout)
            .lines()
            .map(str::to_owned)
            .collect();
        theirs.sort();
        assert_eq!(theirs.join("\n") + "\n", run.stdout);
    }
}

// ============================================================================
// Caps on the output
// ============================================================================

#[test]
fn the_caret_pattern_on_a_file_above_the_stored_line_cap_prints_the_marker_and_the_exact_total() {
    let repo = SearchRepo::new();
    let source: String = (1..=10_500).map(|i| format!("line {i}\n")).collect();
    repo.write("big.txt", source);
    repo.track_all();

    let run = repo.search(&["-E", "^"]);
    assert_eq!(run.code, 0);
    assert!(
        run.stdout
            .contains("total: 10500 lines in 1 file, all listed or counted;"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains(
            "note: 500 lines in 1 file are counted, not listed (stored-line cap 10000)\n"
        ),
        "{}",
        run.stdout
    );
    assert!(
        run.stderr.contains(
            "[skim] lines elided beyond 10000 of 10500 — use -c or -l for every file, or narrow the pattern"
        ),
        "{}",
        run.stderr
    );
    assert!(
        run.stdout.len() < 150_000,
        "output size {}",
        run.stdout.len()
    );

    // `-c` counts every line.
    let counts = repo.search(&["-E", "^", "-c"]);
    assert_eq!(counts.stdout, "big.txt:10500\n");
}

#[test]
fn context_stops_at_the_cap_and_the_marker_states_the_hidden_line_count() {
    let repo = SearchRepo::new();
    let mut source = String::new();
    for _ in 0..1100 {
        source.push_str("MARK\n");
        source.push_str(&"pad\n".repeat(200));
    }
    repo.write("ctx.txt", source);
    repo.track_all();

    let run = repo.search(&["-C", "100", "MARK", "--all"]);
    assert_eq!(run.code, 0);
    assert!(
        run.stdout
            .contains("note: 119900 context lines are not shown (context cap 100000)\n"),
        "{}",
        &run.stdout[run.stdout.len().saturating_sub(400)..]
    );
    assert!(
        run.stderr.contains(
            "[skim] context lines elided beyond 100000 of 219900 — use a smaller -C, or narrow the pattern"
        ),
        "{}",
        run.stderr
    );
    assert!(
        run.stdout
            .contains("total: 1100 lines in 1 file, all listed or counted;")
    );
    assert!(
        run.stdout.len() < 4_000_000,
        "output size {}",
        run.stdout.len()
    );
}

// ============================================================================
// Patterns
// ============================================================================

#[test]
fn a_regex_of_nested_thousand_fold_repeats_exits_2_with_the_pattern_and_no_panic() {
    let repo = SearchRepo::new();
    repo.write("a.txt", "needle\n");
    repo.track_all();
    let pattern = "((a{1000}){1000}){1000}";
    let started = Instant::now();
    let run = repo.search(&["-E", pattern]);
    assert_eq!(run.code, 2);
    assert_eq!(run.stdout, "");
    assert!(
        run.stderr
            .contains(&format!("invalid pattern \"{pattern}\"")),
        "{}",
        run.stderr
    );
    assert!(!run.stderr.contains("panicked"));
    assert!(started.elapsed() < Duration::from_secs(10));
}

// ============================================================================
// Path names
// ============================================================================

#[test]
fn a_path_with_a_newline_and_an_escape_byte_prints_as_one_quoted_path() {
    let repo = SearchRepo::new();
    repo.write("we\nird\u{1b}[31m.txt", "needle one\n");
    repo.write("ok.txt", "needle ok\n");
    repo.track_all();

    let run = repo.search(&["-E", "needle"]);
    assert_eq!(run.code, 0);
    assert!(!run.stdout.contains('\u{1b}'), "no raw ESC byte");
    assert!(
        run.stdout
            .contains("\"we\\nird\\033[31m.txt\":1: needle one\n"),
        "{}",
        run.stdout
    );
    assert!(run.stdout.contains("ok.txt:1: needle ok\n"));
    assert!(run.stdout.contains("total: 2 lines in 2 files,"));

    let files = repo.search(&["-l", "needle"]);
    assert!(!files.stdout.contains('\u{1b}'));
    assert_eq!(files.stdout.lines().count(), 2, "{:?}", files.stdout);
    let counts = repo.search(&["-c", "needle"]);
    assert!(!counts.stdout.contains('\u{1b}'));
    assert_eq!(counts.stdout.lines().count(), 2, "{:?}", counts.stdout);

    let json = json_of(&repo.search(&["needle", "--json"]));
    assert!(
        json["files"]
            .as_array()
            .unwrap()
            .iter()
            .any(|f| f["path"] == "we\nird\u{1b}[31m.txt")
    );
}

#[cfg(unix)]
#[test]
fn a_path_that_is_not_utf8_prints_with_octal_escapes_and_is_marked_lossy_in_json() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    let repo = SearchRepo::new();
    let name = OsStr::from_bytes(b"bad\xff.txt");
    if fs::write(repo.root().join(name), "needle two\n").is_err() {
        // This file system rejects names that are not UTF-8.
        return;
    }
    repo.write("ok.txt", "needle ok\n");
    repo.track_all();

    let text = repo.search(&["-E", "needle"]);
    assert_eq!(text.code, 0);
    assert!(
        text.stdout.contains("\"bad\\377.txt\":1: needle two\n"),
        "{}",
        text.stdout
    );

    let json = json_of(&repo.search(&["needle", "--json"]));
    let lossy = json["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path_lossy"] == true)
        .expect("a lossy path is marked");
    assert!(lossy["path"].as_str().unwrap().starts_with("bad"));
}

#[cfg(unix)]
#[test]
fn a_word_query_with_a_tracked_name_that_is_not_utf8_exits_0_and_marks_the_path_lossy() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;

    let repo = SearchRepo::new();
    let name = OsStr::from_bytes(b"bad\xff-alpha.rs");
    if let Err(error) = fs::write(repo.root().join(name), "// alpha beta\n") {
        eprintln!("file system rejects non-UTF-8 names: {error}");
        return;
    }
    repo.write("a.rs", "// alpha beta\n".repeat(20));
    repo.track_all();

    let text = repo.search(&["alpha beta"]);
    assert_eq!(text.code, 0, "{}", text.stderr);
    let lossy_at = text.stdout.find("\"bad\\377-alpha.rs\"  ").unwrap();
    let other_at = text.stdout.find("\na.rs  ").unwrap();
    assert!(lossy_at < other_at, "{}", text.stdout);
    let run = repo.search(&["alpha beta", "--json"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let json = json_of(&run);
    assert_eq!(json["files"][0]["path"], "bad\u{fffd}-alpha.rs");
    assert_eq!(json["files"][0]["path_lossy"], true);
    assert_eq!(json["files"][0]["words_matched"], 2);
    assert_eq!(json["files_with_all_words"], 2);
}

#[test]
fn a_word_definition_pointer_quotes_the_path_and_escapes_the_name() {
    let repo = SearchRepo::new();
    let path = "src/bad\n\u{202e}.js";
    let name = "AlphaBeta_\u{202e}\u{7f}";
    // Two lines hold all three words, so only the pointer shows the name.
    repo.write(
        path,
        format!("{0}{0}function {name}() {{}}\n", "// alpha beta gamma\n"),
    );
    repo.track_all();

    let run = repo.search(&["alpha beta gamma"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.lines()
            .contains(&r#"def "src/bad\n\342\200\256.js":3-3: AlphaBeta_\u{202e}\x7F, doc: gamma"#),
        "{}",
        run.stdout
    );
    assert!(!run.stdout.contains(['\u{202e}', '\u{7f}']));
    let value = json_of(&repo.search(&["alpha beta gamma", "--json"]));
    assert_eq!(value["files"][0]["path"], path);
    assert_eq!(value["files"][0]["definition"]["name"], name);
}

#[test]
fn the_added_definition_line_is_escaped_and_holds_no_body_text() {
    let repo = SearchRepo::new();
    let path = "src/bad\n\u{202e}.js";
    let name = "Alpha_\u{202e}\u{7f}";
    // The winner takes `gamma` from its comment. The other definition takes it
    // from its body, on a line that the two listed lines leave out.
    repo.write(
        path,
        format!(
            "// alpha beta gamma\nfunction alpha_beta() {{}}\n\
             function {name}() {{\n  const gamma = \"body-text-marker\";\n}}\n"
        ),
    );
    repo.track_all();

    let run = repo.search(&["alpha beta gamma"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.lines()
            .contains(&r#"def "src/bad\n\342\200\256.js":3-5: Alpha_\u{202e}\x7F"#),
        "{}",
        run.stdout
    );
    assert!(!run.stdout.contains(['\u{202e}', '\u{7f}']));
    assert!(!run.stdout.contains("body-text-marker"), "{}", run.stdout);

    let json_run = repo.search(&["alpha beta gamma", "--json"]);
    assert!(!json_run.stdout.contains("body-text-marker"));
    let value = json_of(&json_run);
    let files = value["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["path"], path);
    assert_eq!(files[0]["added_definition"]["name"], name);
}

#[test]
fn the_extra_definition_line_is_escaped_and_holds_no_body_text() {
    let repo = SearchRepo::new();
    let path = "src/bad\n\u{202e}.js";
    let name = "Zed_\u{202e}\u{7f}";
    // Two lines hold all three words, so no listed line shows the definition
    // with two words in its body and none in its name.
    repo.write(
        path,
        format!(
            "{}function alpha_beta() {{}}\n\
             function {name}() {{\n  go(beta, gamma, \"body-text-marker\");\n}}\n",
            "// alpha beta gamma\n".repeat(2)
        ),
    );
    repo.track_all();

    let run = repo.search(&["alpha beta gamma"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.lines()
            .contains(&r#"def "src/bad\n\342\200\256.js":4-6: Zed_\u{202e}\x7F"#),
        "{}",
        run.stdout
    );
    assert!(!run.stdout.contains(['\u{202e}', '\u{7f}']));
    assert!(!run.stdout.contains("body-text-marker"), "{}", run.stdout);

    let json_run = repo.search(&["alpha beta gamma", "--json"]);
    assert!(!json_run.stdout.contains("body-text-marker"));
    let value = json_of(&json_run);
    let files = value["files"].as_array().unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0]["path"], path);
    assert_eq!(files[0]["extra_definition"]["name"], name);
}

#[test]
fn markdown_search_omits_section_names_for_shared_heading_rows() {
    let repo = SearchRepo::new();
    repo.write("valid.md", "# Control\n\nneedle\n");
    repo.write("lower-first.md", "## Lower\r# Higher\n\nneedle\n");
    repo.write("higher-first.md", "# Higher\r## Lower\n\nneedle\n");
    repo.write("main.rs", "fn needle_guide() {}\n");
    repo.track_all();

    let run = repo.search(&["needle", "--all"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    for line in [
        "higher-first.md:3: needle",
        "lower-first.md:3: needle",
        "valid.md:3: [Control] needle",
    ] {
        assert!(run.lines().contains(&line), "{}", run.stdout);
    }

    let note = "2 Markdown files have too many headings or headings that share a line; their sections are not shown";
    let expected = format!("skim search: {note}\n");
    assert_eq!(run.stderr, expected);
    let word = repo.search(&["needle guide", "--def", "--tokens", "1000"]);
    assert_eq!(word.code, 0, "{}", word.stderr);
    assert!(
        word.stdout
            .contains("def main.rs:1-1:\nfn needle_guide() {}")
    );
    assert_eq!(word.stderr, "", "no Markdown line prints");
    for query in ["needle", "needle guide"] {
        let run = repo.search(&[query, "--json"]);
        assert_eq!(run.code, 0, "{}", run.stderr);
        assert!(run.stderr.is_empty());
        assert_eq!(json_of(&run)["notices"], serde_json::json!([note]));
    }
}

#[test]
fn markdown_search_escapes_controls_in_section_prefixes_and_source() {
    let repo = SearchRepo::new();
    repo.write(
        "guide.md",
        "Alpha\x1b\u{202e}\rBeta needle\n-----\n\nneedle below it: ALPHA BETA GAMMA\n\nALPHA BETA GAMMA\n",
    );
    repo.track_all();

    let run = repo.search(&["needle", "--all"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(!run.stdout.contains(['\x1b', '\u{202e}', '\r']));
    for line in [
        r"guide.md:1: Alpha\x1B\u{202e}\x0DBeta needle",
        r"guide.md:4: [Alpha\x1B\u{202e}\x0DBeta needle] needle below it: ALPHA BETA GAMMA",
    ] {
        assert!(run.lines().contains(&line), "{}", run.stdout);
    }

    let word = repo.search(&["ALPHA BETA GAMMA"]);
    assert_eq!(word.code, 0, "{}", word.stderr);
    assert!(!word.stdout.contains(['\x1b', '\u{202e}', '\r']));
    assert!(
        word.lines()
            .contains(&r"def guide.md:1-6: Alpha\x1B\u{202e}\x0DBeta needle"),
        "{}",
        word.stdout
    );
}

#[test]
fn markdown_search_limits_stored_heading_names_at_a_utf8_boundary() {
    let repo = SearchRepo::new();
    let prefix = format!("alpha beta {}", "x".repeat(244));
    repo.write("guide.md", format!("# {prefix}é-tail\n\nneedle\n"));
    repo.track_all();

    let run = repo.search(&["needle", "--all", "--json"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let json = json_of(&run);
    let holder = &json["files"][0]["occurrences"][0]["holder"];
    assert_eq!(holder, &format!("{prefix}…[+7 bytes]"));

    let word = json_of(&repo.search(&["alpha beta", "--json"]));
    let note = "1 names exceed 256 bytes: call names with a query word, and declaration names and headings with or without one. Read the files with skim FILE --mode=full.";
    assert!(
        word["notices"]
            .as_array()
            .unwrap()
            .contains(&Value::from(note))
    );
    assert!(word["files"][0].get("definition").is_none());
}

#[test]
fn markdown_search_escapes_brackets_when_the_heading_cut_removes_the_close() {
    let repo = SearchRepo::new();
    let prefix = "x".repeat(255);
    repo.write("guide.md", format!("# {prefix}[guide]\n\nneedle\n"));
    repo.track_all();

    let run = repo.search(&["needle", "--all"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let line = format!(r"guide.md:3: [{prefix}\x5B…\x5B+6 bytes\x5D] needle");
    assert!(run.lines().contains(&line.as_str()), "{}", run.stdout);

    let json = json_of(&repo.search(&["needle", "--all", "--json"]));
    assert_eq!(
        json["files"][0]["occurrences"][0]["holder"],
        format!("{prefix}[…[+6 bytes]")
    );
}

#[test]
fn markdown_search_bounds_the_output_of_a_long_heading_with_many_hits() {
    const HEADING_BYTES: usize = 100_000;
    const HITS: usize = 1_000;
    let repo = SearchRepo::new();
    let name = "x".repeat(HEADING_BYTES);
    repo.write(
        "guide.md",
        format!("# {name}\n\n{}", "needle\n".repeat(HITS)),
    );
    repo.track_all();

    let holder = format!("{}…[+99744 bytes]", &name[..256]);
    let text = bounded_search(&repo, &["needle", "--all", "--full"]);
    assert_eq!(text.code, 0, "{}", text.stderr);
    assert!(text.stdout.len() < 320_000, "{} bytes", text.stdout.len());
    assert_eq!(
        text.stdout.matches(&format!("[{holder}] needle\n")).count(),
        HITS
    );

    let json = bounded_search(&repo, &["needle", "--all", "--json"]);
    assert_eq!(json.code, 0, "{}", json.stderr);
    assert!(json.stdout.len() < 430_000, "{} bytes", json.stdout.len());
    let value = json_of(&json);
    let hits = value["files"][0]["occurrences"].as_array().unwrap();
    assert_eq!(hits.len(), HITS);
    assert!(hits.iter().all(|hit| hit["holder"] == holder));
}

#[test]
fn markdown_search_shows_sections_at_but_not_above_the_heading_cap() {
    let repo = SearchRepo::new();
    let headings = "# Part\n".repeat(9_999);
    repo.write(
        "at-cap.md",
        format!("{headings}# Needle Guide\n\nneedle guide\n"),
    );
    repo.write(
        "over-cap.md",
        format!("{headings}# Extra\n# Needle Guide\n\nneedle guide\n"),
    );
    repo.track_all();

    let note = "1 Markdown file has too many headings or headings that share a line; its sections are not shown";
    for (query, flags) in [("needle", &["--all"][..]), ("needle guide", &[][..])] {
        let mut args = vec![query];
        args.extend_from_slice(flags);
        let text = bounded_search(&repo, &args);
        assert_eq!(text.code, 0, "{}", text.stderr);
        assert_eq!(text.stderr, format!("skim search: {note}\n"));
        let lines = text.lines();
        assert!(lines.contains(&"at-cap.md:10002: [Needle Guide] needle guide"));
        assert!(lines.contains(&"over-cap.md:10003: needle guide"));
        assert!(!text.stdout.contains("def over-cap.md:"));

        args.push("--json");
        let json = bounded_search(&repo, &args);
        assert_eq!(json.code, 0, "{}", json.stderr);
        assert!(json.stderr.is_empty());
        let value = json_of(&json);
        assert_eq!(value["notices"], serde_json::json!([note]));
        assert_eq!(value["parse"]["unlabelled_files"], 0);
        let files = value["files"].as_array().unwrap();
        let [at, over] = files.as_slice() else {
            panic!("expected both Markdown files");
        };
        assert_eq!(at["path"], "at-cap.md");
        assert_eq!(at["occurrences"][0]["holder"], "Needle Guide");
        assert_eq!(over["path"], "over-cap.md");
        assert_eq!(over["labelled"], true);
        let hit = &over["occurrences"][0];
        assert_eq!(hit["role"], "text");
        assert_eq!(hit["holder"], Value::Null);
        assert_eq!(hit["holder_range"], Value::Null);
        if flags.is_empty() {
            assert_eq!(at["definition"]["name"], "Needle Guide");
            assert!(over.get("definition").is_none());
        }
    }
}

#[test]
fn a_markdown_file_above_the_heading_cap_does_not_block_a_unique_code_body() {
    let repo = SearchRepo::new();
    let headings = "# Part\n".repeat(10_000);
    repo.write("guide.md", format!("{headings}# work\n\nwork\n"));
    repo.write("main.rs", "fn work() {\n    ready();\n}\n");
    repo.track_all();

    let lines = bounded_search(&repo, &["work", "--all"]);
    assert_eq!(lines.code, 0, "{}", lines.stderr);
    assert_eq!(
        lines.stderr,
        "skim search: 1 Markdown file has too many headings or headings that share a line; its sections are not shown\n"
    );
    let run = bounded_search(&repo, &["work", "--def"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.stderr, "", "no Markdown line prints");
    assert!(
        run.stdout
            .contains("def main.rs:1-3:\nfn work() {\n    ready();\n}\n")
    );
}

#[test]
fn markdown_search_names_sections_only_in_markdown_files() {
    let repo = SearchRepo::new();
    for file in [".env", "data.yaml", "data.toml", "data.json", "guide.md"] {
        repo.write(
            file,
            "# Alpha beta\n\nneedle = 1\n\nALPHA BETA GAMMA\nALPHA BETA GAMMA\n",
        );
    }
    repo.track_all();

    let run = repo.search(&["needle", "--all", "--json"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let json = json_of(&run);
    let files = json["files"].as_array().unwrap();
    assert_eq!(files.len(), 5);
    for file in files {
        let hit = &file["occurrences"][0];
        assert_eq!(hit["line"], 3);
        if file["path"] == "guide.md" {
            assert_eq!(hit["holder"], "Alpha beta");
        } else {
            assert_eq!(hit["holder"], Value::Null, "{file}");
        }
    }

    let word = repo.search(&["ALPHA BETA GAMMA"]);
    assert_eq!(word.code, 0, "{}", word.stderr);
    let pointers: Vec<_> = word
        .lines()
        .into_iter()
        .filter(|line| line.starts_with("def "))
        .collect();
    assert_eq!(pointers, ["def guide.md:1-6: Alpha beta"]);
}

#[test]
fn a_called_name_with_bidi_and_del_prints_escaped() {
    let repo = SearchRepo::new();
    let name = "alpha_\u{202e}\u{7f}";
    repo.write("src/main.sh", format!("# alpha beta\n{name}\n"));
    repo.write("src/defs.sh", format!("{name}() {{\n  :\n}}\n"));
    repo.track_all();
    let run = repo.search(&["alpha beta", "--limit", "1"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.stdout
            .contains("def src/defs.sh:1-3: alpha_\\u{202e}\\x7F, called from src/main.sh:2\n"),
        "{}",
        run.stdout
    );
    assert!(!run.stdout.contains(['\u{202e}', '\u{7f}']));
    let value = json_of(&repo.search(&["alpha beta", "--limit", "1", "--json"]));
    assert_eq!(value["called_definitions"][0]["name"], name);
}

#[test]
fn a_javascript_called_name_with_bidi_and_del_prints_escaped() {
    let repo = SearchRepo::new();
    let name = "alpha_\u{202e}\u{7f}";
    repo.write("src/main.js", format!("// alpha beta\n{name}();\n"));
    repo.write("src/defs.js", format!("function {name}() {{}}\n"));
    repo.track_all();

    let run = repo.search(&["alpha beta", "--limit", "1"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.lines()
            .contains(&"def src/defs.js:1-1: alpha_\\u{202e}\\x7F, called from src/main.js:2"),
        "{}",
        run.stdout
    );
    assert!(!run.stdout.contains(['\u{202e}', '\u{7f}']));

    let json = repo.search(&["alpha beta", "--limit", "1", "--json"]);
    assert_eq!(json.code, 0, "{}", json.stderr);
    let value = json_of(&json);
    assert_eq!(
        value["called_definitions"],
        serde_json::json!([
            {"name":name, "path":"src/defs.js", "line":1, "first_line":1, "end_line":1,
             "caller":{"path":"src/main.js", "line":2}}
        ])
    );
}

#[test]
fn the_long_name_note_counts_matching_calls_and_all_long_declaration_names() {
    let repo = SearchRepo::new();
    let name = format!("alpha_{}", "x".repeat(1994));
    let unrelated = "z".repeat(2000);
    repo.write(
        "src/main.rs",
        format!("// alpha beta\nfn run() {{ {name}(); {unrelated}(); }}\n"),
    );
    repo.write(
        "src/defs.rs",
        format!("fn {name}() {{}}\nfn {unrelated}() {{}}\n"),
    );
    repo.track_all();
    let run = repo.search(&["alpha beta", "--limit", "1"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let note = "3 names exceed 256 bytes: call names with a query word, and declaration names and headings with or without one. Read the files with skim FILE --mode=full.";
    assert!(
        run.stdout.contains(&format!("note: {note}\n")),
        "{}",
        run.stdout
    );
    assert!(!run.stdout.lines().any(|line| line.starts_with("called:")));
    let pointers: Vec<_> = run
        .stdout
        .lines()
        .filter(|line| line.starts_with("def "))
        .collect();
    assert_eq!(pointers, ["def src/main.rs:2-2: run, doc: alpha, beta"]);
    let value = json_of(&repo.search(&["alpha beta", "--limit", "1", "--json"]));
    assert_eq!(value["called_definitions"], serde_json::json!([]));
    assert!(
        value["notices"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!(note))
    );
}

#[cfg(unix)]
#[test]
fn a_called_definition_in_a_path_that_is_not_utf8_is_quoted_and_marked_lossy() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt as _;
    let repo = SearchRepo::new();
    let name = OsStr::from_bytes(b"src/bad\xff.rs");
    repo.write("src/main.rs", "// alpha beta\nfn run() { read_alpha(); }\n");
    if let Err(error) = fs::write(repo.root().join(name), "fn read_alpha() {}\n") {
        eprintln!("file system rejects non-UTF-8 names: {error}");
        return;
    }
    repo.track_all();
    let run = repo.search(&["alpha beta", "--limit", "1"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.stdout
            .contains("def \"src/bad\\377.rs\":1-1: read_alpha, called from src/main.rs:2\n"),
        "{}",
        run.stdout
    );
    let value = json_of(&repo.search(&["alpha beta", "--limit", "1", "--json"]));
    assert_eq!(value["called_definitions"][0]["path"], "src/bad\u{fffd}.rs");
    assert_eq!(value["called_definitions"][0]["path_lossy"], true);
    assert_eq!(value["files"].as_array().unwrap().len(), 1);
}

// ============================================================================
// The root walk
// ============================================================================

/// Run `git init` and `git add -A` in `dir` with no user configuration.
fn git_init_and_add(dir: &Path, home: &Path) {
    for args in [&["init", "-q", "."][..], &["add", "-A"][..]] {
        let status = Command::new("git")
            .current_dir(dir)
            .env("HOME", home)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .args(args)
            .status()
            .unwrap();
        assert!(status.success());
    }
}

#[test]
fn a_folder_below_the_home_folder_that_holds_a_repository_searches_only_that_folder() {
    let repo = SearchRepo::new();
    let home = repo.home().to_path_buf();
    fs::create_dir_all(home.join("work")).unwrap();
    fs::write(home.join("top.txt"), "needle top\n").unwrap();
    fs::write(home.join("work/in.txt"), "needle in\n").unwrap();
    git_init_and_add(&home, &home);

    let run = repo.search_in(&home.join("work"), &["-l", "needle"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.stdout, "in.txt\n");
    assert!(!run.stderr.contains("searching"), "{}", run.stderr);
}

#[test]
fn a_git_ceiling_stops_the_root_walk_and_a_folder_outside_a_repository_is_searched_alone() {
    let repo = SearchRepo::new();
    repo.write("top.txt", "needle top\n");
    repo.write("sub/deep/in.txt", "needle in\n");
    repo.track_all();
    let sub = repo.root().join("sub");
    let deep = sub.join("deep");

    // Without a ceiling, the walk finds the repository above the folder.
    let open = repo.search_in(&deep, &["-l", "needle"]);
    assert_eq!(open.stdout, "sub/deep/in.txt\ntop.txt\n");

    // A ceiling at `sub` stops the walk below it: the folder is the root.
    let mut cmd = repo.skim();
    cmd.current_dir(&deep)
        .env("GIT_CEILING_DIRECTORIES", sub.canonicalize().unwrap())
        .args(["search", "-l", "needle"]);
    let run = finish(&mut cmd);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.stdout, "in.txt\n");

    // A folder with no repository above it is searched alone.
    let plain = tempfile::tempdir().unwrap();
    fs::write(plain.path().join("p.txt"), "needle plain\n").unwrap();
    let run = repo.search_in(plain.path(), &["-l", "needle"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.stdout, "p.txt\n");
}

// ============================================================================
// Analytics
// ============================================================================

/// The row count of every table in the analytics database, by table name.
fn analytics_row_counts(db: &Path) -> BTreeMap<String, usize> {
    let conn = rusqlite::Connection::open(db).expect("the analytics database exists");
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table'")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    tables
        .into_iter()
        .map(|table| {
            let count: usize = conn
                .query_row(&format!("SELECT COUNT(*) FROM \"{table}\""), [], |row| {
                    row.get(0)
                })
                .unwrap();
            (table, count)
        })
        .collect()
}

/// Every table of the analytics database holds no text value that contains `needle`.
fn assert_analytics_holds_no_text(db: &Path, needle: &str) {
    let conn = rusqlite::Connection::open(db).expect("the analytics database exists");
    for table in analytics_row_counts(db).keys() {
        let mut stmt = conn.prepare(&format!("SELECT * FROM \"{table}\"")).unwrap();
        let columns = stmt.column_count();
        let mut rows = stmt.query([]).unwrap();
        while let Some(row) = rows.next().unwrap() {
            for column in 0..columns {
                if let Ok(text) = row.get::<_, String>(column) {
                    assert!(
                        !text.contains(needle),
                        "table {table} holds the pattern: {text}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_query_records_no_analytics_row_and_none_holds_a_token_shaped_pattern() {
    let repo = SearchRepo::new();
    repo.write("a.rs", "pub fn needle() {}\n");
    repo.track_all();
    let db = repo.home().join("analytics.db");
    let pattern = format!("{}{}", "ghp_", "A".repeat(36));

    // A read of a file records a row: the database exists and is readable.
    // The process joins its background writers before it exits, so the row is
    // there when the run ends.
    let mut read = repo.skim();
    read.env_remove("SKIM_DISABLE_ANALYTICS")
        .env("SKIM_ANALYTICS_DB", &db)
        .arg("a.rs");
    assert_eq!(finish(&mut read).code, 0);
    let before = analytics_row_counts(&db);
    assert!(
        before.values().sum::<usize>() > 0,
        "the read of a file left a row to count: {before:?}"
    );

    let mut query = repo.skim();
    query
        .env_remove("SKIM_DISABLE_ANALYTICS")
        .env("SKIM_ANALYTICS_DB", &db)
        .args(["search", &pattern]);
    assert_eq!(finish(&mut query).code, 1);

    assert_eq!(
        analytics_row_counts(&db),
        before,
        "a query changed the rows of the analytics database"
    );
    assert_analytics_holds_no_text(&db, &pattern);
}

// ============================================================================
// Files that block a reader
// ============================================================================

#[cfg(unix)]
#[test]
fn a_tracked_path_replaced_by_a_fifo_is_unreadable_and_the_query_ends() {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt as _;

    let repo = SearchRepo::new();
    repo.write("pipe.txt", "needle\n");
    repo.write("ok.txt", "needle\n");
    repo.track_all();
    let fifo = repo.root().join("pipe.txt");
    fs::remove_file(&fifo).unwrap();
    let c_path = CString::new(fifo.as_os_str().as_bytes()).unwrap();
    // SAFETY: `c_path` is a valid NUL-terminated path that lives for the call.
    let rc = unsafe { libc::mkfifo(c_path.as_ptr(), 0o644) };
    assert_eq!(rc, 0, "mkfifo");

    let mut child = repo
        .std_search_command(&["needle", "--json"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the query did not end within 10 seconds");
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let output = child.wait_with_output().unwrap();
    // ok.txt matches, so the query ends with a match.
    assert_eq!(
        status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let json: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["total_lines"], 1);
    assert_eq!(json["left_out"]["unreadable"], 1);
    assert_eq!(json["searched_files"], 1);
}

#[test]
fn a_long_macro_name_is_clipped_in_the_notice_and_in_json() {
    const NAME_BYTES: usize = 100_000;
    let repo = SearchRepo::new();
    let name = "m".repeat(NAME_BYTES);
    repo.write("src/lib.rs", format!("{name}! {{ fn needle() {{}} }}\n"));
    repo.track_all();
    let clipped = format!("{}…[+99744 bytes]", &name[..256]);

    for args in [&["needle"][..], &["needle", "--tokens", "300"]] {
        let run = bounded_search(&repo, args);
        assert_eq!(run.code, 0, "{} bytes of stderr", run.stderr.len());
        assert!(
            run.stderr.len() < 1_000,
            "{args:?}: {} bytes of stderr",
            run.stderr.len()
        );
        assert!(
            run.stderr
                .contains(&format!("definitions from macro blocks: {clipped}!\n")),
            "{args:?}"
        );
    }

    let json = bounded_search(&repo, &["needle", "--json"]);
    assert_eq!(json.code, 0);
    assert!(json.stdout.len() < 3_000, "{} bytes", json.stdout.len());
    assert_eq!(json_of(&json)["definitions"]["sites"][0]["macro"], clipped);
}

#[test]
fn the_macro_notice_names_ten_macros_and_counts_the_rest() {
    let repo = SearchRepo::new();
    for index in 0..22 {
        repo.write(
            &format!("src/f{index:02}.rs"),
            format!("mac_{index:02}! {{ fn needle() {{}} }}\n"),
        );
    }
    repo.track_all();
    let names: Vec<String> = (0..10).map(|index| format!("mac_{index:02}!")).collect();
    let notice = format!(
        "skim search: definitions from macro blocks: {} and 12 more\n",
        names.join(", ")
    );

    for args in [&["needle"][..], &["needle", "--tokens", "300"]] {
        let run = bounded_search(&repo, args);
        assert_eq!(run.code, 0, "{}", run.stderr);
        assert!(run.stderr.contains(&notice), "{args:?}: {}", run.stderr);
        assert!(!run.stderr.contains("mac_10!"), "{args:?}: {}", run.stderr);
        assert!(run.stderr.len() < 1_000, "{args:?}: {}", run.stderr);
    }
}
