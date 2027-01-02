//! Integration tests: `skim search` scans the files of a repository at query time.
//!
//! Each test builds a small git repository, runs the real binary and checks
//! stdout, stderr and the exit code. The sandbox pins the working folder and
//! the home folder, so a test never reads the state of the machine.

mod common;

use std::fs;
#[cfg(unix)]
use std::io::Read as _;
#[cfg(unix)]
use std::process::Stdio;

#[cfg(unix)]
use common::printed_command::{printed_command, run_in_shells};
use common::search_repo::{Run, SearchRepo, finish};
use rskim_tokens::{Counter, Encoding};
use serde_json::Value;
use std::sync::LazyLock;

fn budget_tokens(text: &str) -> usize {
    static COUNTER: LazyLock<Counter> = LazyLock::new(|| Counter::new(Encoding::Cl100k).unwrap());
    COUNTER.count(text)
}

#[test]
fn a_search_budget_that_fits_keeps_both_streams() {
    let repo = launch_repo();
    for query in ["launch_worker", "launch worker"] {
        let plain = repo.search(&[query]);
        assert_eq!(plain.code, 0);
        assert!(plain.stdout.contains("total:"));
        for n in [plain.stdout.len(), budget_tokens(&plain.stdout)] {
            let run = repo.search(&[query, "--tokens", &n.to_string()]);
            assert_eq!(run.code, 0);
            assert_eq!(run.stdout, plain.stdout);
            assert_eq!(run.stderr, plain.stderr);
        }
    }
    let unique = repo.search(&["launch_worker", "--def"]);
    let budget = repo.search(&["launch_worker", "--def", "--tokens", "5000"]);
    assert!(unique.stdout.contains("def src/workers/launch.rs:1-5:\n"));
    assert_eq!(budget.stdout, unique.stdout);
    assert_eq!(budget.stderr, unique.stderr);
}

#[test]
fn a_search_budget_does_not_change_match_status() {
    let repo = launch_repo();
    let hit = repo.search(&["launch_worker", "--tokens", "1"]);
    assert_eq!(hit.code, 0);
    assert!(hit.stdout.contains("total:"));
    assert!(!hit.stdout.contains("src/workers/launch.rs"));
    let miss = repo.search(&["no_such_worker", "--tokens", "1"]);
    assert_eq!(miss.code, 1);
    assert!(miss.stdout.is_empty());
}

#[test]
fn a_search_budget_can_print_two_bodies_and_keep_call_marks() {
    let repo = SearchRepo::new();
    repo.write(
        "a.rs",
        "fn find_lamp() { let amber = 1; }\nfn work() { find_lamp(); }\n",
    );
    repo.write(
        "b.rs",
        "\nfn find_lamp() { let green = 2; }\nfn work() { find_lamp(); }\n",
    );
    let run = repo.search(&["find_lamp", "--def", "--tokens", "500"]);
    assert_eq!(run.code, 0);
    let (list, rest) = run.stdout.split_once("def a.rs:1-1:\n").unwrap();
    assert!(list.contains("2 of 2"), "{list}");
    assert!(list.contains("b.rs:2-2"), "{list}");
    assert!(rest.contains("def b.rs:2-2:\nfn find_lamp() { let green = 2; }"));
    assert!(rest.contains("a.rs:2: [work] (def 1)"), "{rest}");
    assert!(rest.contains("b.rs:3: [work] (def 2)"), "{rest}");
    assert!(budget_tokens(&run.stdout) <= 500);
}

#[test]
fn a_c_family_doc_comment_points_to_the_function_and_prints_its_body() {
    let repo = SearchRepo::new();
    for (path, value) in [("finder.c", "0"), ("finder.cpp", "nullptr")] {
        repo.write(
            path,
            format!("// fetch data\nstruct Entry *finder(int id) {{\n    return {value};\n}}\n"),
        );
        let plain = repo.search(&["fetch data", "-g", path]);
        let body = repo.search(&["fetch data", "-g", path, "--def", "--tokens", "500"]);
        assert!(
            plain
                .stdout
                .contains(&format!("def {path}:2-4: finder, doc: fetch, data")),
            "{}",
            plain.stdout
        );
        assert!(body.stdout.contains(&format!("def {path}:2-4: doc: fetch, data\nstruct Entry *finder(int id) {{\n    return {value};\n}}")), "{}", body.stdout);
    }
}

#[test]
fn a_search_budget_with_no_qualifying_body_keeps_the_usual_view() {
    let repo = SearchRepo::new();
    repo.write("a.rs", "fn lamp() {} // north\n");
    let plain = repo.search(&["north lamp", "--tokens", "500"]);
    let run = repo.search(&["north lamp", "--def", "--tokens", "500"]);
    assert_eq!(run.code, 0);
    assert_eq!(run.stdout, plain.stdout);
    assert_eq!(run.stderr.lines().count(), plain.stderr.lines().count() + 1);
    assert!(run.stderr.contains("no qualifying definition"));
    assert!(budget_tokens(&run.stdout) <= 500);
}

#[test]
fn a_word_search_with_a_body_counts_usual_lines_without_showing_them() {
    let repo = SearchRepo::new();
    repo.write("a.rs", "fn north_lamp() { let amber = 1; }\n");
    repo.write("b.rs", "// north lamp on the ridge\n");
    let plain = repo.search(&["north lamp", "--tokens", "1000"]);
    let body = repo.search(&["north lamp", "--def", "--tokens", "1000"]);
    assert!(plain.stdout.contains("north lamp on the ridge"));
    assert!(
        body.stdout
            .contains("def a.rs:1-1:\nfn north_lamp() { let amber = 1; }")
    );
    assert!(
        body.stdout.contains("1 matching line not shown"),
        "{}",
        body.stdout
    );
    assert!(body.stdout.contains("same search without --def"));
    assert!(!body.stdout.contains("files:") && !body.stdout.contains("called:"));
    assert!(!body.stdout.contains("on the ridge") && !body.stdout.contains("[skim]"));
    assert!(body.stderr.is_empty(), "{}", body.stderr);
}

#[test]
fn a_word_body_needs_no_usual_line_note_when_all_matches_are_inside() {
    let repo = SearchRepo::new();
    repo.write("a.rs", "fn north_lamp() {\n    // north lamp\n}\n");
    let run = repo.search(&["north lamp", "--def", "--tokens", "1000"]);
    assert_eq!(run.code, 0);
    assert!(run.stdout.contains("def a.rs:1-3:\nfn north_lamp()"));
    assert!(!run.stdout.contains("not shown"), "{}", run.stdout);
}

#[test]
fn a_word_body_counts_every_matching_line_of_every_file_outside_it() {
    let repo = SearchRepo::new();
    let note = "    // a red fox runs\n";
    let callers: String = (0..20)
        .map(|i| format!("fn go_{i}() {{ red_fox(); }}\n"))
        .collect();
    repo.write(
        "a.rs",
        format!("fn red_fox() {{\n{}}}\n{callers}", note.repeat(3)),
    );
    for i in 0..5 {
        repo.write(&format!("b{i}.rs"), "// the red fox sleeps\n");
    }
    let run = repo.search(&["red fox", "--def", "--tokens", "1500", "--limit", "1"]);
    assert_eq!(run.code, 0);
    assert!(run.stdout.contains("def a.rs:1-5:\nfn red_fox() {"));
    assert!(
        run.stdout
            .contains("\n25 matching lines not shown; use the same search without --def\n"),
        "{}",
        run.stdout
    );
}

#[test]
fn a_line_that_two_printed_bodies_share_counts_one_time() {
    let repo = SearchRepo::new();
    repo.write(
        "a.rs",
        "fn red_fox_a() {\n} fn red_fox_b() {\n}\n// red fox\n",
    );
    let run = repo.search(&["red fox", "--def", "--tokens", "1500"]);
    assert!(run.stdout.contains("def a.rs:1-2:\n"), "{}", run.stdout);
    assert!(run.stdout.contains("def a.rs:2-3:\n"), "{}", run.stdout);
    assert!(
        run.stdout
            .contains("\n1 matching line not shown; use the same search without --def\n"),
        "{}",
        run.stdout
    );
}

#[test]
fn a_cut_labelled_answer_counts_the_summary_lines_that_it_drops() {
    let repo = SearchRepo::new();
    let callers: String = (0..6)
        .map(|i| format!("fn go_{i}() {{ zed_fn(); }}\n"))
        .collect();
    repo.write(
        "a.rs",
        format!(
            "use crate::zed_fn;\npub fn zed_fn() {{}}\n{callers}{}",
            "// zed_fn\n".repeat(30)
        ),
    );
    let plain = repo.search(&["zed_fn"]);
    assert!(
        plain
            .stdout
            .contains("lines in 1 file, all listed or counted; ")
    );
    let is_summary = |line: &&str| !line.contains("a.rs:") && !line.starts_with("total:");
    let all = plain.stdout.lines().filter(is_summary).count();
    let mut cuts = 0;
    for n in [1, 80, 95, 110, 125] {
        let run = repo.search(&["zed_fn", "--tokens", &n.to_string()]);
        if run.stdout == plain.stdout {
            continue;
        }
        let shown = run
            .stdout
            .lines()
            .filter(is_summary)
            .filter(|line| !line.starts_with("[skim]"))
            .count();
        let cut = match all - shown {
            0 => String::new(),
            1 => " (1 summary line cut)".to_owned(),
            k => format!(" ({k} summary lines cut)"),
        };
        cuts += usize::from(!cut.is_empty());
        let total = format!("total: 38 lines in 1 file, not all listed or counted{cut}; ");
        assert!(run.stdout.contains(&total), "{n}: {total}\n{}", run.stdout);
        assert!(n == 1 || budget_tokens(&run.stdout) <= n, "{}", run.stdout);
    }
    assert!(cuts > 0);
}

#[test]
fn a_small_budget_prints_the_whole_answer_when_the_cut_one_is_not_smaller() {
    let repo = SearchRepo::new();
    repo.write("a.rs", "fn small_red_box() {}\n");
    let whole = repo.search(&["small_red_box", "--def", "--tokens", "500"]);
    assert!(
        whole
            .stdout
            .contains("def a.rs:1-1:\nfn small_red_box() {}")
    );
    for n in ["1", "35"] {
        let run = repo.search(&["small_red_box", "--def", "--tokens", n]);
        assert_eq!(run.stdout, whole.stdout, "{n}");
        assert_eq!(run.stderr, whole.stderr, "{n}");
    }
}

#[test]
fn a_body_left_out_does_not_add_to_the_match_lines() {
    let repo = SearchRepo::new();
    repo.write(
        "a.rs",
        format!("fn huge_thing() {{\n{}}}\n", "    step();\n".repeat(300)),
    );
    let run = repo.search(&["huge_thing", "--def", "--tokens", "1000000"]);
    assert!(run.stdout.contains("bodies: 0 of 1; 1 line cap\n"));
    let marker = "[skim] bodies elided beyond 0 of 1 — use skim FILE --symbol NAME";
    assert!(
        run.stdout
            .contains(&format!("\n{marker}\ntotal: 1 line in 1 file, all listed")),
        "{}",
        run.stdout
    );
    assert!(run.stderr.starts_with(&format!("skim search: {marker};")));
}

#[test]
fn bodies_past_the_count_limit_are_named_with_a_remedy_that_helps() {
    let repo = SearchRepo::new();
    let source: String = (1..=25)
        .map(|i| format!("fn alpha_beta_{i:02}() {{}}\n"))
        .collect();
    repo.write("a.rs", &source);
    let run = repo.search(&["alpha beta", "--def", "--tokens", "100000"]);
    assert!(run.stdout.starts_with("bodies: 20 of 25; 5 body limit\n"));
    for i in 21..=25 {
        let name =
            format!("  a.rs:{i}-{i} alpha_beta_{i}: body limit; use skim FILE --symbol NAME\n");
        assert!(run.stdout.contains(&name), "{name}{}", run.stdout);
    }
    let marker = "[skim] bodies elided beyond 20 of 25 — use skim FILE --symbol NAME";
    assert!(
        run.stdout.contains(&format!("{marker}\n")),
        "{}",
        run.stdout
    );
    assert_eq!(
        run.stderr,
        format!(
            "skim search: {marker}; bodies left out: a.rs:21-21 alpha_beta_21; a.rs:22-22 alpha_beta_22; a.rs:23-23 alpha_beta_23; +2 more\n"
        )
    );
}

#[cfg(unix)]
#[test]
fn a_search_budget_cut_notice_precedes_stdout() {
    let repo = launch_repo();
    let (mut reader, writer) = std::io::pipe().unwrap();
    let mut command = repo.std_search_command(&["launch_worker", "--tokens", "1"]);
    command
        .stdout(Stdio::from(writer.try_clone().unwrap()))
        .stderr(Stdio::from(writer));
    let mut child = command.spawn().unwrap();
    drop(command);
    let mut merged = String::new();
    reader.read_to_string(&mut merged).unwrap();
    assert!(child.wait().unwrap().success());
    assert!(merged.starts_with("skim search: [skim]"), "{merged}");
    assert!(merged.contains("\n[skim]"), "{merged}");
    assert!(merged.contains("\ntotal:"), "{merged}");
}

// ============================================================================
// Fixtures and helpers
// ============================================================================

/// A repository with one definition, one call and one hit of each other role.
fn launch_repo() -> SearchRepo {
    let repo = SearchRepo::new();
    repo.write(
        "src/workers/launch.rs",
        "pub fn launch_worker(\n    slot: u32,\n) -> u32 {\n    slot\n}\n\npub fn launch_worker_pool() {}\n",
    );
    repo.write(
        "src/commands/worker.rs",
        "use crate::workers::launch::launch_worker;\n\n// launch_worker starts one pane\npub fn run() {\n    let s = \"launch_worker\";\n    launch_worker(1);\n}\n",
    );
    repo.write(
        "docs/design.md",
        "# Design\n\nlaunch_worker starts one pane\n",
    );
    repo.write("notes.txt", "launch_worker=1\n");
    repo.write(".env", "SECRET=launch_worker\n");
    repo.track_all();
    repo
}

/// The stdout of a run as one JSON object. The output must be one line.
fn json_of(run: &Run) -> Value {
    assert_eq!(run.stdout.lines().count(), 1, "one line: {}", run.stdout);
    assert!(run.stdout.ends_with('\n'));
    serde_json::from_str(&run.stdout).expect("stdout is one JSON object")
}

/// The `path` of each listed line (`path:LINE: text`), in output order.
fn listed_paths(stdout: &str) -> Vec<String> {
    let mut paths = Vec::new();
    for line in stdout.lines() {
        let Some((path, rest)) = line.split_once(':') else {
            continue;
        };
        let digits = rest.split(':').next().unwrap_or("");
        let is_listed = !digits.is_empty()
            && digits.bytes().all(|b| b.is_ascii_digit() || b == b',')
            && !path.contains(' ');
        if is_listed && !paths.iter().any(|p| p == path) {
            paths.push(path.to_owned());
        }
    }
    paths
}

/// The count that `-c` printed for one path.
fn count_of(run: &Run, path: &str) -> Option<usize> {
    run.stdout.lines().find_map(|line| {
        let (name, count) = line.rsplit_once(':')?;
        (name == path).then(|| count.parse().ok())?
    })
}

/// The file header lines of the word view (`path  word=N ...`).
fn word_headers(stdout: &str) -> Vec<String> {
    stdout
        .lines()
        .filter_map(|line| {
            let (path, rest) = line.split_once("  ")?;
            let first = rest.split(' ').next()?;
            (first.contains('=') && !path.contains(' ')).then(|| path.to_owned())
        })
        .collect()
}

// ============================================================================
// Definition text
// ============================================================================

#[test]
fn def_prints_the_exact_lf_source_slice_below_the_site() {
    let repo = SearchRepo::new();
    let text = b"// before\nfn lookup() {\n    step();\n}\n// after\n";
    repo.write("a.rs", text);
    let expected = &text[b"// before\n".len()..text.len() - b"// after\n".len()];

    let run = repo.search(&["lookup", "--def"]);

    assert_eq!(run.code, 0);
    assert_eq!(run.stderr, "");
    let after_header = run.stdout.strip_prefix("def a.rs:2-4:\n").unwrap();
    let (body, _) = after_header.split_once("total: ").unwrap();
    assert_eq!(body.as_bytes(), expected);
}

#[test]
fn def_json_keeps_the_exact_crlf_source_slice_on_the_site() {
    let repo = SearchRepo::new();
    let text = b"// before\r\nfn lookup() {\r\n    step();\r\n}\r\n// after\r\n";
    repo.write("a.rs", text);
    let expected = &text[b"// before\r\n".len()..text.len() - b"// after\r\n".len()];

    let run = repo.search(&["lookup", "--def", "--json", "--limit", "1"]);

    assert_eq!(run.code, 0);
    assert_eq!(run.stderr, "");
    let json = json_of(&run);
    let definitions = &json["definitions"];
    assert_eq!(definitions["count"], 1);
    assert_eq!(definitions["at_least"], false);
    let [site] = definitions["sites"].as_array().unwrap().as_slice() else {
        panic!("expected exactly one site: {definitions}");
    };
    assert_eq!(site["path"], "a.rs");
    assert_eq!(site["line"], 2);
    assert_eq!(site["first_line"], 2);
    assert_eq!(site["end_line"], 4);
    assert_eq!(site["text"].as_str().unwrap().as_bytes(), expected);
    assert!(site.get("text_lines_hidden").is_none());
}

#[test]
fn def_without_a_unique_definition_keeps_the_view_and_exit_code() {
    let repo = SearchRepo::new();
    repo.write("a.rs", "fn clash() {}\nfn run() { caller(); }\n");
    repo.write("b.rs", "fn clash() {}\n");

    for (name, count, code) in [("missing", 0, 1), ("caller", 0, 0), ("clash", 2, 0)] {
        let plain = repo.search(&[name, "--limit", "1"]);
        let def = repo.search(&[name, "--limit", "1", "--def"]);
        assert_eq!(def.code, code, "{name}");
        assert_eq!(def.code, plain.code, "{name}");
        assert_eq!(def.stdout, plain.stdout, "{name}");
        assert_eq!(
            def.stderr,
            format!(
                "{}skim search: --def prints no definition text: {count} definitions (needs exactly 1)\n",
                plain.stderr,
            ),
            "{name}",
        );
    }
}

#[test]
fn def_counts_declarations_on_the_same_line_and_across_files() {
    let repo = SearchRepo::new();
    repo.write("probe.js", "class A { view() {} } class B { view() {} }\n");

    for count in [2, 3] {
        if count == 3 {
            repo.write("other.js", "class C { view() {} }\n");
        }
        for mut args in [vec!["view"], vec!["view", "--json"]] {
            let plain = repo.search(&args);
            args.push("--def");
            let def = repo.search(&args);

            assert_eq!(plain.code, 0);
            assert_eq!(def.code, plain.code);
            assert_eq!(
                def.stderr,
                format!(
                    "{}skim search: --def prints no definition text: {count} definitions (needs exactly 1)\n",
                    plain.stderr,
                ),
            );
            if args.contains(&"--json") {
                let [def_json, plain_json] = [&def, &plain].map(|run| {
                    let mut json = json_of(run);
                    json.as_object_mut().unwrap().remove("duration_ms");
                    json
                });
                assert_eq!(def_json, plain_json);
            } else {
                assert_eq!(def.stdout, plain.stdout);
            }
        }
    }
}

#[test]
fn def_rejects_incompatible_cli_flags_and_patterns_in_both_formats() {
    let repo = SearchRepo::new();
    let cases: &[(&[&str], &str)] = &[
        (&["lookup", "-l"], "--def cannot be combined with -l"),
        (&["lookup", "-c"], "--def cannot be combined with -c"),
        (&["lookup", "-E"], "--def cannot be combined with -E"),
        (&["lookup", "-F"], "--def cannot be combined with -F"),
        (
            &["lookup", "--offset", "0"],
            "--def cannot be combined with --offset",
        ),
        (&["a.b"], "--def requires a bare identifier"),
    ];
    for (args, message) in cases {
        let mut args = args.to_vec();
        args.push("--def");
        let run = repo.search(&args);
        assert_eq!(run.code, 2, "{args:?}");
        assert_eq!(run.stdout, "", "{args:?}");
        assert_eq!(run.stderr, format!("skim search: {message}\n"));

        args.push("--json");
        let run = repo.search(&args);
        assert_eq!(run.code, 2, "{args:?}");
        assert_eq!(json_of(&run), serde_json::json!({ "error": message }));
    }
}

#[test]
fn token_limits_accept_both_forms_and_include_both_bounds() {
    let repo = SearchRepo::new();
    repo.write("src/lib.rs", "fn glaze_pot() {}\n");
    for args in [
        &["--tokens", "1", "glaze_pot"][..],
        &["glaze_pot", "--tokens=10000000"],
    ] {
        let run = repo.search(args);
        assert_eq!(run.code, 0, "{args:?}: {run:?}");
        assert!(!run.stdout.is_empty(), "{args:?}");
    }
}

#[test]
fn bad_token_limits_exit_2_with_no_output() {
    let repo = SearchRepo::new();
    for value in ["10000001", "0", "", "porcelain"] {
        let args = ["glaze_pot", "--tokens", value];
        let run = repo.search(&args);
        assert_eq!(run.code, 2, "{args:?}: {run:?}");
        assert_eq!(run.stdout, "", "{args:?}");
        assert_eq!(
            run.stderr,
            format!(
                "skim search: --tokens needs a whole number from 1 to 10000000, got {value:?}\n"
            ),
        );
    }
}

#[test]
fn token_limit_conflicts_exit_2_without_a_corrected_command() {
    let repo = SearchRepo::new();
    for (extra, message) in [
        (&["-C", "0"][..], "--tokens cannot be combined with -C"),
        (&["--full"][..], "--tokens cannot be combined with --full"),
        (
            &["--offset=0"][..],
            "--tokens cannot be combined with --offset",
        ),
        (
            &["--def", "--all"][..],
            "--def with --tokens cannot be combined with --all",
        ),
        (
            &["-l", "--offset=0"][..],
            "--tokens cannot be combined with -l",
        ),
        (&["-c", "--full"][..], "--tokens cannot be combined with -c"),
    ] {
        let mut args = vec!["glaze_pot", "--tokens=450"];
        args.extend_from_slice(extra);
        let run = repo.search(&args);
        assert_eq!(run.code, 2, "{args:?}: {run:?}");
        assert_eq!(run.stdout, "", "{args:?}");
        assert_eq!(run.stderr, format!("skim search: {message}\n"), "{args:?}");
    }
}

#[test]
fn json_format_for_token_limit_errors_is_one_object() {
    let repo = SearchRepo::new();
    for (args, message) in [
        (
            &["glaze_pot", "--tokens=450", "--json"][..],
            "--tokens cannot be combined with --json",
        ),
        (
            &["glaze pot", "--def", "--json"][..],
            "--def with a list of words needs --tokens",
        ),
    ] {
        let run = repo.search(args);
        assert_eq!(run.code, 2, "{args:?}: {run:?}");
        assert_eq!(json_of(&run), serde_json::json!({"error": message}));
        assert_eq!(run.stderr, format!("skim search: {message}\n"));
    }
}

// ============================================================================
// The labelled view
// ============================================================================

#[test]
fn markdown_search_output_matches_the_golden_file() {
    let repo = SearchRepo::new();
    repo.write(
        "guide.md",
        include_bytes!("fixtures/markdown_section/guide.md"),
    );
    repo.git(&["add", "guide.md"]);

    repo.skim()
        .args(["search", "--all", "Setup"])
        .assert()
        .success()
        .stderr("")
        .stdout(&include_bytes!("fixtures/markdown_section/search.stdout")[..]);
}

#[test]
fn markdown_search_names_the_innermost_section_for_full_and_partial_hits() {
    let repo = SearchRepo::new();
    repo.write(
        "nested.md",
        "target before\n\n# Outer\n\n## target heading\n\ntarget inside\n\ntargetable\n",
    );
    repo.track_all();

    let run = repo.search(&["target", "--all", "--full"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    for line in [
        "nested.md:1: target before",
        "nested.md:5: ## target heading",
        "nested.md:7: [target heading] target inside",
        "nested.md:9: [target heading] targetable",
    ] {
        assert!(run.lines().contains(&line), "{}", run.stdout);
    }
}

#[test]
fn markdown_search_restores_the_outer_heading_after_a_quote_or_list_item() {
    let repo = SearchRepo::new();
    repo.write(
        "quote.md",
        "# Outer\n\n> # Quoted\n>\n> needle inside\n\nneedle after\n",
    );
    repo.write(
        "list.md",
        "# Outer\n\n- # Listed\n\n  needle inside\n\n- needle next item\n\nneedle after\n",
    );
    repo.write("top.md", "> # Quoted\n>\n> needle inside\n\nneedle after\n");
    repo.track_all();

    let run = repo.search(&["needle", "--all", "--full"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    for line in [
        "quote.md:5: [Quoted] > needle inside",
        "quote.md:7: [Outer] needle after",
        "list.md:5: [Listed] needle inside",
        "list.md:7: [Outer] - needle next item",
        "list.md:9: [Outer] needle after",
        "top.md:3: [Quoted] > needle inside",
        "top.md:5: needle after",
    ] {
        assert!(
            run.lines().contains(&line),
            "missing {line:?}: {}",
            run.stdout
        );
    }
}

#[test]
fn markdown_search_keeps_brackets_in_version_and_link_headings() {
    let repo = SearchRepo::new();
    repo.write(
        "CHANGELOG.md",
        "# [1.2.0] - 2026-01-01\n\n- The retry delay is longer.\n",
    );
    repo.write(
        "guide.md",
        "# [Retry guide](guide.md)\n\nThe retry delay is longer.\n",
    );
    repo.track_all();

    let run = repo.search(&["retry delay"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    for line in [
        "CHANGELOG.md:3: [[1.2.0] - 2026-01-01] - The retry delay is longer.",
        "guide.md:3: [[Retry guide](guide.md)] The retry delay is longer.",
    ] {
        assert!(
            run.lines().contains(&line),
            "missing {line:?}: {}",
            run.stdout
        );
    }
}

#[test]
fn markdown_search_escapes_unbalanced_brackets_and_the_doc_limit_label() {
    let repo = SearchRepo::new();
    repo.write("unpaired.md", "# Part] one [two\n\nneedle\n");
    repo.write("marker.md", "# Guide [Retry] [doc limited]\n\nneedle\n");
    repo.track_all();

    let run = repo.search(&["needle", "--all", "--full"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    for line in [
        r"unpaired.md:3: [Part\x5D one \x5Btwo] needle",
        r"marker.md:3: [Guide \x5BRetry\x5D \x5Bdoc limited\x5D] needle",
    ] {
        assert!(
            run.lines().contains(&line),
            "missing {line:?}: {}",
            run.stdout
        );
    }
}

#[test]
fn markdown_search_escapes_heading_delimiters_only_in_text_labels() {
    let repo = SearchRepo::new();
    let name = "def names: Review [Retry], doc: Delay\u{2028}A\u{2029}B";
    repo.write(
        "guide.md",
        format!("# {name}\n\nRetry delay once.\nRetry delay twice.\n"),
    );
    repo.track_all();

    let run = repo.search(&["-w", "retry delay"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let escaped = r"\x64ef names: Review [Retry], doc\x3A Delay\u{2028}A\u{2029}B";
    assert!(
        run.lines()
            .contains(&format!("def guide.md:1-4: {escaped}").as_str()),
        "{}",
        run.stdout
    );

    let run = repo.search(&["retry delay"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.lines()
            .contains(&format!("guide.md:1: # {name}").as_str())
    );
    assert!(
        run.lines()
            .contains(&format!("guide.md:3: [{escaped}] Retry delay once.").as_str()),
        "{}",
        run.stdout
    );

    let json = json_of(&repo.search(&["retry delay", "--json"]));
    assert_eq!(json["files"][0]["definition"]["name"], name);
    assert_eq!(json["files"][0]["occurrences"][0]["holder"], name);
}

#[test]
fn markdown_heading_inline_hits_omit_their_prefix_but_code_keeps_its_prefix() {
    let repo = SearchRepo::new();
    let heading = "> # `spanhit` <!-- htmlhit --> [linkhit](desthit) partialhits";
    repo.write("guide.md", format!("{heading}\n"));
    repo.write("main.rs", "fn outer() { let _ = \"spanhit\"; }\n");
    repo.track_all();

    let expected = format!("guide.md:1: {heading}");
    for query in ["spanhit", "htmlhit", "linkhit", "desthit", "partialhit"] {
        let run = repo.search(&[query, "--all", "--full"]);
        assert_eq!(run.code, 0, "{}", run.stderr);
        assert!(run.lines().contains(&expected.as_str()), "{}", run.stdout);
        if query == "spanhit" {
            assert!(
                run.lines()
                    .contains(&"main.rs:1: [outer] fn outer() { let _ = \"spanhit\"; }")
            );
        }
    }
}

#[test]
fn markdown_search_json_keeps_the_holder_on_body_and_heading_lines() {
    let repo = SearchRepo::new();
    repo.write(
        "guide.md",
        include_bytes!("fixtures/markdown_section/guide.md"),
    );
    repo.track_all();

    let run = repo.search(&["Setup", "--all", "--json"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let json = json_of(&run);
    assert_eq!(json["definitions"]["count"], 0);
    let occurrences = json["files"][0]["occurrences"].as_array().unwrap();
    let [atx, body, setext] = occurrences.as_slice() else {
        panic!("expected two headings and a body line: {json}");
    };
    for (hit, line, range) in [(atx, 1, [1, 8]), (body, 3, [1, 8]), (setext, 9, [9, 12])] {
        assert_eq!(hit["line"], line);
        assert_eq!(hit["role"], "text");
        assert_eq!(hit["holder"], "Setup");
        assert_eq!(hit["holder_range"], serde_json::json!(range));
    }
}

#[test]
fn markdown_sections_are_not_definition_bodies() {
    let repo = SearchRepo::new();
    repo.write("guide.md", "# Setup\n\nSetup and test\n\nSetupTools\n");
    repo.track_all();

    let unique = repo.search(&["-w", "Setup", "--all", "--def"]);
    assert_eq!(unique.code, 0, "{}", unique.stderr);
    assert!(unique.stderr.contains("0 definitions (needs exactly 1)"));
    assert!(
        unique
            .lines()
            .contains(&"guide.md:3: [Setup] Setup and test")
    );
    assert!(!unique.stdout.contains("SetupTools"));

    let budget = repo.search(&["-w", "Setup", "--def", "--tokens", "5000"]);
    assert_eq!(budget.code, 0, "{}", budget.stderr);
    assert!(budget.stderr.contains("no qualifying definition"));
    assert!(budget.lines().contains(&"def: none in labelled files"));
}

#[test]
fn a_markdown_heading_does_not_add_a_definition_of_the_same_name() {
    let repo = SearchRepo::new();
    repo.write("guide.md", "# Setup\n\n## Setup guide\n\nOnly Markdown.\n");
    repo.write("main.rs", "fn Setup() {\n    ready();\n}\n");
    repo.track_all();

    for args in [&["Setup", "--def"][..], &["-w", "Setup", "--def"]] {
        let run = repo.search(args);
        assert_eq!(run.code, 0, "{}", run.stderr);
        assert!(run.stderr.is_empty(), "{}", run.stderr);
        assert!(
            run.stdout
                .contains("def main.rs:1-3:\nfn Setup() {\n    ready();\n}\n")
        );
        assert!(!run.stdout.contains("Only Markdown."));
    }
    for args in [&["Setup"][..], &["-w", "Setup"]] {
        let run = repo.search(args);
        assert_eq!(run.code, 0, "{}", run.stderr);
        let definitions: Vec<_> = run
            .stdout
            .lines()
            .filter(|line| line.starts_with("def "))
            .collect();
        assert_eq!(definitions, ["def main.rs:1-3: fn Setup() {"], "{args:?}");
    }
    let word = json_of(&repo.search(&["Setup guide", "--json"]));
    assert_eq!(word["files"][0]["definition"]["name"], "Setup guide");
}

#[test]
fn a_three_word_heading_does_not_make_a_two_word_code_body_weaker() {
    let repo = SearchRepo::new();
    repo.write("a.rs", "fn fetch_data() {}\n");
    repo.write("guide.md", "# fetch data lock\n\nOnly Markdown.\n");
    repo.track_all();

    let run = repo.search(&["fetch data lock", "--def", "--tokens", "1000"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(run.stdout.contains("def a.rs:1-1:\nfn fetch_data() {}\n"));
    assert!(!run.stdout.contains("Only Markdown.") && !run.stdout.contains("weaker"));
    let word = json_of(&repo.search(&["fetch data lock", "--json"]));
    assert_eq!(word["files"][0]["definition"]["name"], "fetch data lock");
}

#[test]
fn a_bare_identifier_gives_the_definition_the_calls_and_counts_that_add_up() {
    let repo = launch_repo();
    let run = repo.search(&["launch_worker"]);
    assert_eq!(run.code, 0);
    assert_eq!(run.stderr, "");
    assert_eq!(
        run.stdout,
        "def src/workers/launch.rs:1-5: pub fn launch_worker(\n\
         calls: 1 line in 1 file\n\
         src/commands/worker.rs:6: [run] launch_worker(1);\n\
         other: 1 import, 1 string, 1 comment, 3 text, 1 partial lines (--all lists them)\n\
         total: 9 lines in 5 files, all listed or counted; 5 files searched, 0 left out\n"
    );

    // The total is the sum of the per-file line counts of `-c`.
    let counts = repo.search(&["-c", "launch_worker"]);
    let sum: usize = counts
        .stdout
        .lines()
        .filter_map(|l| l.rsplit_once(':')?.1.parse::<usize>().ok())
        .sum();
    assert_eq!(sum, 9);
}

#[test]
fn a_hit_inside_a_longer_name_is_partial_and_dash_w_drops_it() {
    let repo = launch_repo();
    let all = repo.search(&["launch_worker", "--all"]);
    assert!(
        all.stdout.contains(
            "partial: 1 line in 1 file\nsrc/workers/launch.rs:7: pub fn launch_worker_pool() {}\n"
        ),
        "{}",
        all.stdout
    );

    let whole = repo.search(&["-w", "launch_worker", "--all"]);
    assert_eq!(whole.code, 0);
    assert!(!whole.stdout.contains("partial:"), "{}", whole.stdout);
    assert!(!whole.stdout.contains("launch_worker_pool"));
    assert!(whole.stdout.contains("total: 8 lines in 5 files"));
}

#[test]
fn a_group_above_thirty_lines_prints_line_numbers_and_full_prints_the_text() {
    let repo = SearchRepo::new();
    let mut source = String::from("pub fn target() {}\n");
    for i in 1..=35 {
        source.push_str(&format!("fn f{i}() {{ target(); }}\n"));
    }
    repo.write("src/many.rs", source);
    repo.track_all();

    let compact = repo.search(&["target"]);
    assert_eq!(compact.code, 0);
    assert!(
        compact
            .stdout
            .contains("calls: 35 lines in 1 file (line numbers only; --full adds the text)\n"),
        "{}",
        compact.stdout
    );
    let numbers: Vec<String> = (2..=36).map(|n| n.to_string()).collect();
    assert!(
        compact
            .stdout
            .contains(&format!("src/many.rs:{}\n", numbers.join(","))),
        "{}",
        compact.stdout
    );
    assert!(!compact.stdout.contains("fn f1()"));

    let full = repo.search(&["target", "--full"]);
    assert!(full.stdout.contains("calls: 35 lines in 1 file\n"));
    assert!(
        full.stdout
            .contains("src/many.rs:2: [f1] fn f1() { target(); }\n"),
        "{}",
        full.stdout
    );
    assert!(
        full.stdout
            .contains("src/many.rs:36: [f35] fn f35() { target(); }\n")
    );
}

#[test]
fn all_lists_every_section_and_a_regex_implies_it() {
    let repo = launch_repo();
    let expected = "def src/workers/launch.rs:1-5: pub fn launch_worker(\n\
         calls: 1 line in 1 file\n\
         src/commands/worker.rs:6: [run] launch_worker(1);\n\
         imports: 1 line in 1 file\n\
         src/commands/worker.rs:1: use crate::workers::launch::launch_worker;\n\
         strings: 1 line in 1 file\n\
         src/commands/worker.rs:5: [run] let s = \"launch_worker\";\n\
         comments: 1 line in 1 file\n\
         src/commands/worker.rs:3: [top] // launch_worker starts one pane\n\
         text: 3 lines in 3 files\n\
         .env:1: SECRET=launch_worker\n\
         docs/design.md:3: [Design] launch_worker starts one pane\n\
         notes.txt:1: launch_worker=1\n\
         partial: 1 line in 1 file\n\
         src/workers/launch.rs:7: pub fn launch_worker_pool() {}\n\
         total: 9 lines in 5 files, all listed or counted; 5 files searched, 0 left out\n";
    let run = repo.search(&["launch_worker", "--all"]);
    assert_eq!(run.code, 0);
    assert_eq!(run.stdout, expected);

    // `-E` with an identifier-shaped pattern is not a bare identifier: it lists
    // every section without `--all`.
    let regex = repo.search(&["-E", "launch_worker"]);
    assert_eq!(regex.code, 0);
    assert!(regex.stdout.contains("imports: 1 line in 1 file\n"));
    assert!(regex.stdout.contains("text: 3 lines in 3 files\n"));
    assert!(!regex.stdout.contains("other:"));
}

#[test]
fn context_lines_use_the_path_dash_line_dash_text_form_with_a_separator() {
    let repo = launch_repo();
    let run = repo.search(&["-C", "1", "launch_worker", "--all"]);
    assert_eq!(run.code, 0);
    let lines = run.lines();
    assert!(
        lines.contains(&"src/commands/worker.rs-5-    let s = \"launch_worker\";"),
        "{}",
        run.stdout
    );
    assert!(lines.contains(&"src/commands/worker.rs:6: [run] launch_worker(1);"));
    assert!(lines.contains(&"src/commands/worker.rs-7-}"));
    assert!(lines.contains(&"--"), "a separator between blocks");
    // The attached form gives the same output.
    let attached = repo.search(&["-C1", "launch_worker", "--all"]);
    assert_eq!(attached.stdout, run.stdout);
}

// ============================================================================
// -l and -c
// ============================================================================

#[test]
fn dash_l_and_dash_c_print_rg_forms_in_path_order_and_the_summary_on_stderr() {
    let repo = launch_repo();
    let files = repo.search(&["-l", "launch_worker"]);
    assert_eq!(files.code, 0);
    assert_eq!(
        files.stdout,
        ".env\ndocs/design.md\nnotes.txt\nsrc/commands/worker.rs\nsrc/workers/launch.rs\n"
    );
    assert_eq!(
        files.stderr,
        "skim search: total: 9 lines in 5 files; 5 files searched, 0 left out\n"
    );

    let counts = repo.search(&["-c", "launch_worker"]);
    assert_eq!(
        counts.stdout,
        ".env:1\ndocs/design.md:1\nnotes.txt:1\nsrc/commands/worker.rs:4\nsrc/workers/launch.rs:2\n"
    );
    assert_eq!(counts.stderr, files.stderr);
}

#[test]
fn dash_l_and_dash_c_list_every_file_and_ignore_limit_and_offset() {
    let repo = launch_repo();
    for flag in ["-l", "-c"] {
        let plain = repo.search(&[flag, "launch_worker"]);
        let paged = repo.search(&[flag, "launch_worker", "--limit", "1", "--offset", "2"]);
        assert_eq!(paged.code, 0);
        assert_eq!(paged.stdout, plain.stdout, "{flag} ignores paging");
    }
    let help = repo.search(&["--help"]);
    assert!(help.stdout.contains("--limit and --offset do"));
}

#[test]
fn dash_l_with_a_list_of_words_lists_the_files_that_hold_all_of_them() {
    let repo = SearchRepo::new();
    repo.write("src/fence.ts", "// the fence\n// is not shadowed\n");
    repo.write("src/gate.ts", "// Shadowed by a fence\n");
    repo.write("src/open.ts", "// a fence\n");
    repo.track_all();

    let run = repo.search(&["fence shadowed", "-l"]);
    assert_eq!(run.code, 0);
    assert_eq!(run.stdout, "src/fence.ts\nsrc/gate.ts\n");
    assert_eq!(
        run.stderr,
        "skim search: total: 2 files hold all 2 words; not listed: 1 file holds only some \
         (without -l, skim can list them too); 3 files searched, 0 left out\n"
    );

    let filtered = repo.search(&["fence shadowed", "-l", "-g", "*gate*"]);
    assert_eq!(filtered.stdout, "src/gate.ts\n");
}

#[test]
fn dash_l_with_a_list_of_words_exits_1_if_no_file_holds_all_of_them() {
    let repo = SearchRepo::new();
    repo.write("a.txt", "fence\n");
    repo.write("b.txt", "shadowed\n");
    repo.track_all();

    let partial = repo.search(&["fence shadowed", "-l"]);
    assert_eq!(partial.code, 1);
    assert_eq!(partial.stdout, "");
    assert_eq!(
        partial.stderr,
        "skim search: total: 0 files hold all 2 words; not listed: 2 files hold only some \
         (without -l, skim can list them too); 2 files searched, 0 left out\n"
    );

    let none = repo.search(&["zebra giraffe", "-l"]);
    assert_eq!(none.code, 1);
    assert_eq!(none.stdout, "");
    assert!(none.stderr.contains("no match for"), "{}", none.stderr);
}

// ============================================================================
// Which files are searched
// ============================================================================

#[test]
fn a_lockfile_a_text_file_and_an_extensionless_script_are_searched() {
    let repo = SearchRepo::new();
    repo.write("Cargo.lock", "name = \"needle\"\n");
    repo.write("notes.txt", "needle\n");
    repo.write("bin/run", "#!/bin/sh\necho needle\n");
    repo.write("src/lib.rs", "pub fn other() {}\n");
    repo.track_all();
    let run = repo.search(&["-l", "needle"]);
    assert_eq!(run.code, 0);
    assert_eq!(run.stdout, "Cargo.lock\nbin/run\nnotes.txt\n");
}

#[test]
fn a_toml_file_with_a_backslash_before_a_line_end_does_not_stop_the_query() {
    let repo = SearchRepo::new();
    repo.write("conf/path.toml", "needle = \"C:\\\n\"\n");
    repo.write("src/lib.rs", "pub fn needle() {}\n");
    repo.track_all();

    let run = repo.search(&["needle", "--all"]);

    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert_eq!(run.stderr, "");
    assert_eq!(
        run.stdout,
        "def src/lib.rs:1-1: pub fn needle() {}\n\
         text: 1 line in 1 file\n\
         conf/path.toml:1: needle = \"C:\\\n\
         total: 2 lines in 2 files, all listed or counted; 2 files searched, 0 left out\n"
    );
}

#[test]
fn a_tracked_env_file_is_listed_and_a_glob_leaves_it_out() {
    let repo = launch_repo();
    let listed = repo.search(&["-l", "launch_worker"]);
    assert!(
        listed.stdout.lines().any(|l| l == ".env"),
        "{}",
        listed.stdout
    );

    let without = repo.search(&["-l", "launch_worker", "-g", "!.env"]);
    assert!(!without.stdout.lines().any(|l| l == ".env"));
    assert_eq!(without.code, 0);

    // The help text states the rule.
    let help = repo.search(&["--help"]);
    assert_eq!(help.code, 0);
    assert!(help.stdout.contains(".env"));
    assert!(help.stdout.contains("may hold secrets"));
    assert!(help.stdout.contains("-g '!NAME'"));
}

#[test]
fn an_untracked_file_is_searched_unless_an_ignore_file_leaves_it_out() {
    let repo = SearchRepo::new();
    repo.write(".gitignore", "build/\n");
    repo.write("src/a.rs", "pub fn needle() {}\n");
    repo.track_all();
    repo.write("fresh.rs", "needle\n");
    repo.write("build/gen.rs", "needle\n");
    let run = repo.search(&["-l", "needle"]);
    assert_eq!(run.code, 0);
    assert_eq!(run.stdout, "fresh.rs\nsrc/a.rs\n");
}

#[cfg(unix)]
#[test]
fn files_that_cannot_be_searched_are_counted_under_their_reason() {
    use std::os::unix::fs::PermissionsExt as _;

    let repo = SearchRepo::new();
    repo.write("ok.txt", "needle\n");
    repo.write("blob.bin", b"needle\0binary\n");
    repo.write("latin.txt", b"needle \xff\xfe\n");
    let mut big = vec![b'a'; 5 * 1024 * 1024 + 100];
    big.extend_from_slice(b"\nneedle\n");
    repo.write("big.txt", big);
    repo.write("locked.txt", "needle\n");
    repo.write("gone.txt", "needle\n");
    std::os::unix::fs::symlink("ok.txt", repo.root().join("link.txt")).unwrap();
    repo.track_all();
    fs::remove_file(repo.root().join("gone.txt")).unwrap();
    let locked = repo.root().join("locked.txt");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    // A user that can read a file without permission (root) cannot make one
    // unreadable, so the count of that reason changes with the user.
    let readable_anyway = fs::read(&locked).is_ok();

    let run = repo.search(&["needle", "--json"]);
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(run.code, 0);
    let json = json_of(&run);
    let left_out = &json["left_out"];
    assert_eq!(left_out["binary"], 1);
    assert_eq!(left_out["not_utf8"], 1);
    assert_eq!(left_out["too_large"], 1);
    assert_eq!(left_out["vanished"], 1);
    assert_eq!(left_out["symlink"], 1);
    assert_eq!(left_out["unreadable"], if readable_anyway { 0 } else { 1 });
    let searched = if readable_anyway { 2 } else { 1 };
    assert_eq!(json["searched_files"], searched);

    // The text form names the same reasons.
    let text = repo.search(&["-l", "needle"]);
    assert!(text.stderr.contains("left out ("), "{}", text.stderr);
    assert!(text.stderr.contains("1 binary"));
    assert!(text.stderr.contains("1 not_utf8"));
    assert!(text.stderr.contains("1 too_large"));
    assert!(text.stderr.contains("1 vanished"));
    assert!(text.stderr.contains("1 symlink"));
}

/// A repository with one searchable file and an untracked folder that cannot
/// be listed. The flag is true when the user can list it anyway (root), so the
/// folder gives no walk error.
#[cfg(unix)]
fn repo_with_unlistable_folder() -> (SearchRepo, std::path::PathBuf, bool) {
    use std::os::unix::fs::PermissionsExt as _;

    let repo = SearchRepo::new();
    repo.write("ok.txt", "needle\n");
    repo.track_all();
    let locked = repo.root().join("locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
    let listable_anyway = fs::read_dir(&locked).is_ok();
    (repo, locked, listable_anyway)
}

/// Let the temporary folder be removed again.
#[cfg(unix)]
fn unlock(folder: &std::path::Path) {
    use std::os::unix::fs::PermissionsExt as _;

    fs::set_permissions(folder, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
#[test]
fn debug_lines_print_only_with_skim_debug_and_carry_the_debug_prefix() {
    let (repo, locked, listable_anyway) = repo_with_unlistable_folder();

    let mut cmd = repo.skim();
    cmd.env("SKIM_DEBUG", "1").args(["search", "needle"]);
    let debug = finish(&mut cmd);
    let plain = repo.search(&["needle"]);
    unlock(&locked);

    assert_eq!(debug.code, 0, "{}", debug.stderr);
    for stage in [
        "list:",
        "read and match:",
        "parse and label:",
        "rank and render:",
    ] {
        let line = format!("skim search [debug]: {stage}");
        assert!(debug.stderr.contains(&line), "{line:?}: {}", debug.stderr);
    }
    if !listable_anyway {
        // The error text is quoted, so a path with a control character or a
        // newline cannot start a second line.
        let line = debug
            .stderr
            .lines()
            .find(|l| l.starts_with("skim [debug]: walk error: "))
            .unwrap_or_else(|| panic!("no walk error line: {}", debug.stderr));
        let text = line.trim_start_matches("skim [debug]: walk error: ");
        assert!(
            text.starts_with('"') && text.ends_with('"'),
            "the error text is quoted: {line}"
        );
        assert!(text.contains("locked"), "{line}");
    }
    // A debug line never takes the form of a line that is always on.
    assert!(
        !debug.stderr.contains("skim search: walk error"),
        "{}",
        debug.stderr
    );
    assert!(!plain.stderr.contains("[debug]"), "{}", plain.stderr);
}

#[test]
fn a_thread_limit_of_the_user_bounds_the_pool_and_keeps_the_answer() {
    let repo = SearchRepo::new();
    for i in 0..40 {
        repo.write(
            &format!("src/m{i}.rs"),
            format!("// red fox {i}\nfn red_fox_{i}() {{\n    red_fox();\n}}\n"),
        );
    }
    repo.write("src/lib.rs", "pub fn red_fox() {\n    // red fox\n}\n");
    let run = |limit: Option<&str>, debug: bool, args: &[&str]| {
        let mut cmd = repo.skim();
        if let Some(limit) = limit {
            cmd.env("RAYON_NUM_THREADS", limit);
        }
        if debug {
            cmd.env("SKIM_DEBUG", "1");
        }
        finish(cmd.arg("search").args(args))
    };

    let available = std::thread::available_parallelism().map_or(1, usize::from);
    // Without a limit, the load of the test machine selects 4 or 2 threads.
    for (limit, allowed) in [
        (None, &[4, 2][..]),
        (Some("1"), &[1][..]),
        (Some("2"), &[2][..]),
        (Some("4"), &[4][..]),
        (Some("64"), &[8][..]),
    ] {
        let debug = run(limit, true, &["red_fox"]);
        assert!(
            allowed.iter().any(|&most| {
                let threads = format!("(pool threads: {})", available.min(most));
                debug.stderr.contains(&threads)
            }),
            "{limit:?}: {}",
            debug.stderr
        );
    }
    for args in [
        &["red_fox"][..],
        &["red_fox", "-C", "2"],
        &["red_fox", "--all", "--full"],
        &["red fox"],
        &["red fox", "--tokens", "300"],
        &["red fox", "--def", "--tokens", "300"],
        &["red_fox", "-c"],
    ] {
        let plain = run(None, false, args);
        assert_eq!(plain.code, 0, "{args:?}: {}", plain.stderr);
        for limit in ["1", "2", "4"] {
            let limited = run(Some(limit), false, args);
            assert_eq!(limited.stdout, plain.stdout, "{args:?}, limit {limit}");
            assert_eq!(limited.stderr, plain.stderr, "{args:?}, limit {limit}");
            assert_eq!(limited.code, plain.code, "{args:?}, limit {limit}");
        }
    }
}

#[cfg(unix)]
#[test]
fn a_folder_that_cannot_be_listed_is_counted_as_unreadable() {
    let (repo, locked, listable_anyway) = repo_with_unlistable_folder();

    let run = repo.search(&["needle", "--json"]);
    unlock(&locked);

    assert_eq!(run.code, 0, "{}", run.stderr);
    let json = json_of(&run);
    // The folder is one path the walk could not offer. A user that can list
    // any folder (root) has none.
    let unreadable = if listable_anyway { 0 } else { 1 };
    assert_eq!(json["left_out"]["unreadable"], unreadable);
    assert_eq!(json["searched_files"], 1);
}

#[cfg(unix)]
#[test]
fn a_closed_stderr_pipe_does_not_abort_the_debug_walk() {
    let (repo, locked, listable_anyway) = repo_with_unlistable_folder();
    let baseline = repo.search(&["needle", "--json"]);
    // The closed pipe checks that crate::debug_log! does not abort search.
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let closed = repo
        .std_search_command(&["needle", "--json"])
        .env("SKIM_DEBUG", "1")
        .stderr(Stdio::from(writer))
        .output();
    unlock(&locked);

    let closed = closed.unwrap();
    assert_eq!(closed.status.code(), Some(0));
    assert_eq!(baseline.code, 0, "{}", baseline.stderr);
    let mut stdout: Value = serde_json::from_slice(&closed.stdout).unwrap();
    let mut expected = json_of(&baseline);
    for result in [&mut stdout, &mut expected] {
        result.as_object_mut().unwrap().remove("duration_ms");
    }
    assert_eq!(stdout, expected);
    assert_eq!(
        stdout["left_out"]["unreadable"],
        usize::from(!listable_anyway)
    );
}

// ============================================================================
// Flags
// ============================================================================

/// Five lines that differ in case and in how `alpha` sits in the line.
fn flags_repo() -> SearchRepo {
    let repo = SearchRepo::new();
    repo.write("x.rs", "alpha\nAlpha\nALPHA\nalphabet\nx alpha_y\n");
    repo.write("y.py", "alpha\n");
    repo.write("z.md", "# alpha\n");
    repo.track_all();
    repo
}

#[test]
fn the_match_flags_select_the_lines_that_a_regex_predicts() {
    let repo = flags_repo();
    let cases: [(&[&str], usize); 9] = [
        (&["alpha"], 3),
        (&["-i", "alpha"], 5),
        (&["-S", "alpha"], 5),
        (&["-S", "Alpha"], 1),
        (&["-i", "-S", "Alpha"], 5),
        (&["-w", "alpha"], 1),
        (&["-E", "alpha$"], 1),
        (&["-E", "a.pha"], 3),
        (&["-F", "alpha_y"], 1),
    ];
    for (args, expected) in cases {
        let mut full = vec!["-c"];
        full.extend_from_slice(args);
        let run = repo.search(&full);
        assert_eq!(run.code, 0, "{args:?}");
        assert_eq!(count_of(&run, "x.rs"), Some(expected), "{args:?}");
    }
    // A fixed string reads `.` as a dot.
    let none = repo.search(&["-c", "-F", "a.pha"]);
    assert_eq!(none.code, 1);
}

#[test]
fn glob_and_type_filters_keep_the_files_they_name() {
    let repo = flags_repo();
    let cases: [(&[&str], &str); 7] = [
        (&["-t", "rust"], "x.rs\n"),
        (&["-t", "py"], "y.py\n"),
        (&["-t", "rust", "-t", "py"], "x.rs\ny.py\n"),
        (&["-g", "*.py"], "y.py\n"),
        (&["-g", "!*.py", "-g", "!*.md"], "x.rs\n"),
        (&["-g", "x.rs", "-t", "py"], ""),
        (&["-g", "z.*"], "z.md\n"),
    ];
    for (args, expected) in cases {
        let mut full = vec!["-l", "alpha"];
        full.extend_from_slice(args);
        let run = repo.search(&full);
        assert_eq!(run.stdout, expected, "{args:?}");
        assert_eq!(
            run.code,
            if expected.is_empty() { 1 } else { 0 },
            "{args:?}"
        );
    }
}

#[test]
fn limit_and_offset_page_the_files_of_the_listed_sections() {
    let repo = SearchRepo::new();
    for name in ["a.txt", "b.txt", "c.txt"] {
        repo.write(name, "needle here\n");
    }
    repo.track_all();
    let all = repo.search(&["needle", "--all"]);
    let every = listed_paths(&all.stdout);
    assert_eq!(every, ["a.txt", "b.txt", "c.txt"]);

    let mut paged = Vec::new();
    for offset in ["0", "1", "2"] {
        let page = repo.search(&["needle", "--all", "--limit", "1", "--offset", offset]);
        assert_eq!(page.code, 0);
        paged.extend(listed_paths(&page.stdout));
    }
    assert_eq!(paged, every, "the pages join into the full list");
}

#[test]
fn a_literal_with_a_bracket_is_found_without_dash_e() {
    let repo = SearchRepo::new();
    repo.write("src/a.rs", "fn main() {\n    foo(1);\n    bar();\n}\n");
    repo.track_all();
    let run = repo.search(&["foo(", "-c"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(run.stdout, "src/a.rs:1\n");

    let regex = repo.search(&["-E", "foo("]);
    assert_eq!(regex.code, 2);
    assert!(regex.stderr.contains("invalid pattern \"foo(\""));
}

#[test]
fn an_empty_pattern_is_refused_and_an_empty_match_regex_counts_every_line() {
    let repo = SearchRepo::new();
    repo.write("a.txt", "one\ntwo\n\nthree\n");
    repo.track_all();
    let empty = repo.search(&[""]);
    assert_eq!(empty.code, 2);
    assert_eq!(empty.stdout, "");
    assert_eq!(empty.stderr, "skim search: the pattern is empty\n");

    let every = repo.search(&["-E", "x*", "-c"]);
    assert_eq!(every.code, 0);
    assert_eq!(every.stdout, "a.txt:4\n");
}

// ============================================================================
// Exit codes
// ============================================================================

#[test]
fn exit_codes_and_messages() {
    let repo = launch_repo();
    let hit = repo.search(&["launch_worker"]);
    assert_eq!(hit.code, 0);

    let miss = repo.search(&["zzzzqqq"]);
    assert_eq!(miss.code, 1);
    assert_eq!(miss.stdout, "");
    assert_eq!(
        miss.stderr,
        "skim search: no match for \"zzzzqqq\" (5 files searched, 0 left out)\n"
    );

    let cases: [(&[&str], &str); 7] = [
        (&["-E", "("], "invalid pattern \"(\""),
        (
            &["x", "--root", "/nonexistent-folder-for-skim-test"],
            "--root",
        ),
        (
            &["x", "-t", "nosuchtype"],
            "unknown file type \"nosuchtype\"",
        ),
        (
            &["one", "two"],
            "one pattern only and no path; extra argument \"two\"",
        ),
        (&["-l", "-c", "x"], "-l and -c cannot be combined"),
        (&["--bogus", "x"], "unknown flag \"--bogus\""),
        (&["x", "--limit", "0"], "--limit"),
    ];
    for (args, message) in cases {
        let run = repo.search(args);
        assert_eq!(run.code, 2, "{args:?}");
        assert_eq!(run.stdout, "", "{args:?}");
        assert!(
            run.stderr.starts_with("skim search: ") && run.stderr.contains(message),
            "{args:?}: {}",
            run.stderr
        );
    }
}

#[test]
fn a_root_that_is_a_file_is_refused() {
    let repo = launch_repo();
    let run = repo.search(&["x", "--root", "notes.txt"]);
    assert_eq!(run.code, 2);
    assert!(run.stderr.contains("is not a directory"), "{}", run.stderr);
}

#[test]
fn an_unreadable_git_index_exits_2_and_prints_no_result() {
    let repo = launch_repo();
    fs::write(repo.root().join(".git/index"), b"this is not an index").unwrap();
    let run = repo.search(&["launch_worker"]);
    assert_eq!(run.code, 2);
    assert_eq!(run.stdout, "");
    assert!(run.stderr.starts_with("skim search: "), "{}", run.stderr);
}

#[cfg(unix)]
#[test]
fn a_closed_stdout_pipe_gives_the_pipe_closed_exit_code_and_no_error_text() {
    let repo = launch_repo();
    let mut child = repo
        .std_search_command(&["launch_worker", "--all"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Close the read end before the child writes its first byte.
    drop(child.stdout.take());
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(141));
    assert_eq!(stderr, "");
}

// ============================================================================
// JSON
// ============================================================================

#[test]
fn json_output_is_one_object_with_the_documented_keys() {
    let repo = launch_repo();
    let run = repo.search(&["launch_worker", "--json"]);
    assert_eq!(run.code, 0);
    assert_eq!(run.stderr, "");
    let json = json_of(&run);
    let object = json.as_object().unwrap();
    for key in [
        "query",
        "match_mode",
        "case",
        "view",
        "total_lines",
        "total_files",
        "has_more",
        "definitions",
        "files",
        "searched_files",
        "left_out",
        "parse",
        "cost",
        "notices",
        "duration_ms",
    ] {
        assert!(object.contains_key(key), "missing key {key}");
    }
    assert_eq!(json["query"], "launch_worker");
    assert_eq!(json["view"], "labelled");
    assert_eq!(json["total_lines"], 9);
    assert_eq!(json["total_files"], 5);
    assert_eq!(json["has_more"], false);
    assert_eq!(json["definitions"]["count"], 1);
    assert_eq!(
        json["definitions"]["sites"][0]["path"],
        "src/workers/launch.rs"
    );
    assert_eq!(json["definitions"]["sites"][0]["first_line"], 1);
    assert_eq!(json["definitions"]["sites"][0]["end_line"], 5);
    let files = json["files"].as_array().unwrap();
    assert_eq!(files.len(), 5);
    assert_eq!(files[0]["path"], "src/workers/launch.rs");
    let scores: Vec<f64> = files.iter().map(|f| f["score"].as_f64().unwrap()).collect();
    assert!(
        scores.windows(2).all(|w| w[0] >= w[1]),
        "score does not rise down the list: {scores:?}"
    );
}

#[test]
fn a_usage_error_under_json_prints_an_error_object_and_exits_2() {
    let repo = launch_repo();
    let run = repo.search(&["-l", "-c", "x", "--json"]);
    assert_eq!(run.code, 2);
    let json = json_of(&run);
    assert_eq!(json["error"], "-l and -c cannot be combined");
    assert!(run.stderr.contains("-l and -c cannot be combined"));
}

#[test]
fn the_subcommand_word_as_first_pattern_exits_2_with_one_json_error() {
    let repo = SearchRepo::new();
    let message = "one pattern only; \"search\" is the subcommand, drop it";
    for parts in [
        vec!["search", "foo"],
        vec!["search", "--", "foo"],
        vec!["search", "line\n\u{1b}[31m"],
    ] {
        let run = repo.search(&parts);
        assert_eq!(run.code, 2, "{parts:?}");
        assert_eq!(run.stdout, "", "{parts:?}");
        assert_eq!(run.stderr, format!("skim search: {message}\n"));

        let mut json_parts = vec!["--json"];
        json_parts.extend_from_slice(&parts);
        let run = repo.search(&json_parts);
        assert_json_error("a repeated subcommand", &run);
        assert_eq!(json_of(&run), serde_json::json!({"error": message}));
        assert_eq!(run.stderr, format!("skim search: {message}\n"));
    }
}

#[test]
fn an_extra_argument_exits_2_and_is_named_once_under_json() {
    let repo = SearchRepo::new();
    let message = "one pattern only and no path; extra argument \"line\\n\\u{1b}[31m\"; \
                   quote words as one argument; choose files with --root DIR and -g GLOB";
    let parts = ["foo", "line\n\u{1b}[31m"];

    let run = repo.search(&parts);
    assert_eq!(run.code, 2);
    assert_eq!(run.stdout, "");
    assert_eq!(run.stderr, format!("skim search: {message}\n"));
    assert!(!run.stderr.contains('\u{1b}'), "{:?}", run.stderr);

    let run = repo.search(&["--json", "foo", "line\n\u{1b}[31m"]);
    assert_json_error("an extra argument", &run);
    assert_eq!(json_of(&run), serde_json::json!({"error": message}));
    assert_eq!(run.stderr, format!("skim search: {message}\n"));
    for stream in [&run.stdout, &run.stderr] {
        let body = stream.strip_suffix('\n').unwrap_or(stream);
        assert!(
            body.bytes().all(|b| b >= 0x20 && b != 0x7f),
            "a raw control byte in {stream:?}"
        );
    }
}

/// An exit-2 run under `--json` prints one object that holds only the error
/// message, and the same message on stderr behind the program prefix.
fn assert_json_error(case: &str, run: &Run) {
    assert_eq!(run.code, 2, "{case}: {}", run.stderr);
    assert_eq!(
        run.stdout.lines().count(),
        1,
        "{case}: stdout is not one line: {:?}",
        run.stdout
    );
    let json = json_of(run);
    let object = json
        .as_object()
        .unwrap_or_else(|| panic!("{case}: stdout is not an object: {}", run.stdout));
    assert_eq!(object.len(), 1, "{case}: {}", run.stdout);
    let message = object
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or_else(|| panic!("{case}: no error message: {}", run.stdout));
    assert!(!message.is_empty(), "{case}: the error message is empty");
    assert!(
        run.stderr.starts_with("skim search: ") && run.stderr.contains(message),
        "{case}: {}",
        run.stderr
    );
}

#[test]
fn every_run_time_exit_2_cause_prints_one_error_object_under_json() {
    let repo = launch_repo();
    let broken_index = launch_repo();
    fs::write(
        broken_index.root().join(".git/index"),
        b"this is not an index",
    )
    .unwrap();
    let no_head = launch_repo();
    fs::remove_file(no_head.root().join(".git/HEAD")).unwrap();

    let cases = [
        ("invalid regex", repo.search(&["-E", "(", "--json"])),
        (
            "unknown file type",
            repo.search(&["x", "-t", "nosuchtype", "--json"]),
        ),
        (
            "bad root",
            repo.search(&["x", "--root", "/nonexistent-folder-for-skim-test", "--json"]),
        ),
        (
            "unreadable git index",
            broken_index.search(&["launch_worker", "--json"]),
        ),
        (
            "damaged repository",
            no_head.search(&["--root", "src", "launch_worker", "--json"]),
        ),
        (
            "filesystem root without --root",
            repo.search_in(std::path::Path::new("/"), &["launch_worker", "--json"]),
        ),
    ];
    for (case, run) in &cases {
        assert_json_error(case, run);
    }
}

/// The tracked files are those of the index in the git directory of the root.
/// Neither the environment nor the repository configuration selects another.
#[test]
fn another_index_file_does_not_change_the_files_searched() {
    let repo = launch_repo();
    repo.write(".hidden.rs", "fn hidden() { launch_worker(); }\n");
    repo.track_all();
    let want = repo.search(&["-l", "launch_worker"]);
    assert_eq!(want.code, 0, "{}", want.stderr);
    assert!(want.stdout.contains(".hidden.rs"), "{}", want.stdout);

    let other = launch_repo();
    let other_index = other.canonical_root().join(".git/index");
    for value in [other_index.as_os_str(), "missing".as_ref(), "".as_ref()] {
        let mut cmd = repo.skim();
        cmd.env("GIT_INDEX_FILE", value)
            .args(["search", "-l", "launch_worker"]);
        let run = finish(&mut cmd);
        assert_eq!(run.stdout, want.stdout, "GIT_INDEX_FILE={value:?}");
    }

    let path = other_index.to_str().expect("a UTF-8 path");
    repo.git(&["config", "gitoxide.core.indexFile", path]);
    let configured = repo.search(&["-l", "launch_worker"]);
    assert_eq!(configured.stdout, want.stdout, "gitoxide.core.indexFile");
}

/// The names of replace refs have no effect on the index, so no value of them
/// stops a search.
#[test]
fn a_replace_ref_base_does_not_change_the_files_searched() {
    let repo = launch_repo();
    repo.write(".hidden.rs", "fn hidden() { launch_worker(); }\n");
    repo.track_all();
    let want = repo.search(&["-l", "launch_worker"]);
    assert_eq!(want.code, 0, "{}", want.stderr);

    for value in ["", "/abs", "../x"] {
        let mut cmd = repo.skim();
        cmd.env("GIT_REPLACE_REF_BASE", value)
            .args(["search", "-l", "launch_worker"]);
        let run = finish(&mut cmd);
        assert_eq!(run.code, 0, "{value:?}: {}", run.stderr);
        assert_eq!(run.stdout, want.stdout, "GIT_REPLACE_REF_BASE={value:?}");

        repo.git(&["config", "gitoxide.objects.replaceRefBase", value]);
        let configured = repo.search(&["-l", "launch_worker"]);
        assert_eq!(configured.code, 0, "{value:?}: {}", configured.stderr);
        assert_eq!(configured.stdout, want.stdout, "replaceRefBase={value:?}");
        repo.git(&["config", "--unset", "gitoxide.objects.replaceRefBase"]);
    }
}

/// Run `skim search ARGS` in a working folder that no longer exists. The shell
/// enters a new folder, removes it, then replaces itself with `skim`, so the
/// child starts with a working folder that the system cannot name.
#[cfg(unix)]
fn search_from_a_removed_folder(repo: &SearchRepo, args: &[&str]) -> Run {
    let doomed = repo.home().join("doomed");
    fs::create_dir(&doomed).unwrap();
    let skim = repo.std_search_command(args);
    let mut cmd = std::process::Command::new("sh");
    cmd.arg("-c")
        .arg(r#"cd "$1" && rmdir "$1" && shift && exec "$@""#)
        .arg("sh")
        .arg(&doomed)
        .arg(skim.get_program())
        .args(skim.get_args());
    for (key, value) in skim.get_envs() {
        match value {
            Some(value) => cmd.env(key, value),
            None => cmd.env_remove(key),
        };
    }
    let output = cmd.output().expect("run sh");
    assert!(!doomed.exists(), "the working folder was not removed");
    Run {
        code: output.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

#[cfg(unix)]
#[test]
fn a_removed_working_folder_exits_2_with_the_error_text_and_under_json_one_error_object() {
    let repo = launch_repo();

    let plain = search_from_a_removed_folder(&repo, &["launch_worker"]);
    assert_eq!(plain.code, 2, "{}", plain.stderr);
    assert_eq!(plain.stdout, "");
    assert!(
        plain
            .stderr
            .starts_with("skim search: cannot read the current folder: "),
        "{}",
        plain.stderr
    );

    let json = search_from_a_removed_folder(&repo, &["launch_worker", "--json"]);
    assert_json_error("removed working folder", &json);
    assert!(
        json_of(&json)["error"]
            .as_str()
            .is_some_and(|m| m.starts_with("cannot read the current folder: ")),
        "{}",
        json.stdout
    );
}

#[test]
fn two_runs_of_one_query_give_equal_cost_counters() {
    let repo = launch_repo();
    let first = json_of(&repo.search(&["launch_worker", "--json"]));
    let second = json_of(&repo.search(&["launch_worker", "--json"]));
    assert_eq!(first["cost"], second["cost"]);
    assert_eq!(first["parse"], second["parse"]);
    assert!(first["cost"]["files_read"].as_u64().unwrap() >= 5);
    assert!(first["cost"]["bytes_read"].as_u64().unwrap() > 0);
}

/// A repository of TypeScript files where `ZodType` has each role, in files
/// large enough that parallel runs overlap in time.
fn zod_type_repo() -> SearchRepo {
    let repo = SearchRepo::new();
    let filler: String = (0..1_500)
        .map(|j| format!("export function f{j}(a: number): number {{ return a + {j}; }}\n"))
        .collect();
    for i in 0..24 {
        let hits = match i % 4 {
            0 => "export function ZodType(x: number): number {\n  return x;\n}\n".to_owned(),
            1 => "export function run(): number {\n  return ZodType(1);\n}\n".repeat(1 + i % 3),
            2 => "import { ZodType } from \"./z0\";\nlet t: ZodType;\n".to_owned(),
            _ => "// ZodType note\nconst s = \"ZodType\";\n".repeat(1 + i % 5),
        };
        repo.write(&format!("src/z{i}.ts"), format!("{hits}{filler}"));
    }
    repo.track_all();
    repo
}

/// The labels, and so the order, depend only on the files: the same query
/// under parallel load gives one output.
#[test]
fn one_query_run_many_times_under_parallel_load_gives_one_order() {
    const RUNS: usize = 8;
    const AT_A_TIME: usize = 4;
    let repo = zod_type_repo();
    let args = ["ZodType", "--all"];
    let reference = repo.search(&args);
    assert_eq!(reference.code, 0, "{}", reference.stderr);
    // Every file is labelled: 6 definitions, and the 18 other files listed.
    assert!(
        reference.stdout.contains("note: 6 definitions of ZodType"),
        "{}",
        reference.stdout
    );
    assert_eq!(
        listed_paths(&reference.stdout).len(),
        18,
        "{}",
        reference.stdout
    );
    for _ in 0..RUNS / AT_A_TIME {
        let runs: Vec<Run> = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..AT_A_TIME)
                .map(|_| scope.spawn(|| repo.search(&args)))
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });
        for run in runs {
            assert_eq!(run.code, reference.code);
            assert_eq!(run.stdout, reference.stdout);
            assert_eq!(run.stderr, reference.stderr);
        }
    }
}

// ============================================================================
// Definitions
// ============================================================================

#[test]
fn a_rust_macro_block_shows_the_original_definition_range_and_call_holder() {
    let repo = SearchRepo::new();
    repo.write(
        "src/lib.rs",
        "cfg_rt! {\n    fn task() {\n        task();\n    }\n}\n",
    );
    repo.track_all();

    let run = repo.search(&["task"]);
    assert_eq!(run.code, 0);
    assert!(
        run.lines().contains(&"def src/lib.rs:2-4: fn task() {"),
        "{}",
        run.stdout
    );
    assert!(
        run.lines().contains(&"src/lib.rs:3: [task] task();"),
        "{}",
        run.stdout
    );
    assert_eq!(
        run.stderr,
        "skim search: definitions from macro blocks: cfg_rt!\n"
    );
    let json = json_of(&repo.search(&["task", "--json"]));
    assert_eq!(json["definitions"]["sites"][0]["macro"], "cfg_rt");
    assert_eq!(json["definitions"]["macro_blocks_not_read"], 0);
}

#[test]
fn a_rejected_macro_block_reports_a_singular_definition_miss() {
    let repo = SearchRepo::new();
    repo.write("src/lib.rs", "bad! { needle => needle }\n");
    repo.track_all();

    let run = repo.search(&["needle"]);
    assert_eq!(run.code, 0);
    assert_eq!(
        run.stdout.lines().next(),
        Some("def: none found; 1 macro block in 1 file not read")
    );
    let json = json_of(&repo.search(&["needle", "--json"]));
    assert_eq!(json["definitions"]["macro_blocks_not_read"], 1);
}

#[test]
fn only_a_bare_name_states_a_count_of_unread_macro_blocks() {
    let repo = SearchRepo::new();
    repo.write(
        "src/lib.rs",
        "bitflags! { pub struct Flags: u32 { const ALPHA = 1; } }\n",
    );
    repo.track_all();

    let json = json_of(&repo.search(&["Flags", "--json"]));
    assert_eq!(json["definitions"]["macro_blocks_not_read"], 1);
    for args in [
        &["Flags ALPHA", "--json"][..],
        &["-E", "Flags", "--json"],
        &["u32 {", "--json"],
    ] {
        let json = json_of(&repo.search(args));
        let definitions = json["definitions"].as_object().unwrap();
        assert!(
            !definitions.contains_key("macro_blocks_not_read"),
            "{args:?}: {json}"
        );
    }
}

#[test]
fn an_unread_macro_block_does_not_suppress_a_known_definition_body() {
    let repo = SearchRepo::new();
    repo.write("src/known.rs", "fn needle() {\n    println!(\"hi\");\n}\n");
    repo.write("src/unknown.rs", "bad! { needle => ignored }\n");
    repo.track_all();

    let run = repo.search(&["needle", "--def"]);
    assert_eq!(run.code, 0);
    assert!(
        run.stdout
            .starts_with("def src/known.rs:1-3:\nfn needle() {\n    println!(\"hi\");\n}\n")
    );
    assert_eq!(
        run.stderr,
        "skim search: 1 macro block in 1 file not read\n"
    );

    let json = json_of(&repo.search(&["needle", "--def", "--json"]));
    assert_eq!(json["definitions"]["count"], 1);
    assert_eq!(json["definitions"]["macro_blocks_not_read"], 1);
}

#[test]
fn two_rust_definitions_of_one_name_print_both_and_the_clash_note() {
    let repo = SearchRepo::new();
    repo.write("a/one.rs", "pub fn dup() {}\n");
    repo.write("b/two.rs", "pub fn dup() {}\nfn t() { dup(); }\n");
    repo.track_all();
    let run = repo.search(&["dup"]);
    assert_eq!(run.code, 0);
    let lines = run.lines();
    assert!(
        lines.contains(&"def a/one.rs:1-1: pub fn dup() {}"),
        "{}",
        run.stdout
    );
    assert!(lines.contains(&"def b/two.rs:1-1: pub fn dup() {}"));
    assert!(lines.contains(&"b/two.rs:2: [t] (def 1) fn t() { dup(); }"));
    assert!(lines.contains(&"note: 2 definitions of dup; call lines assigned to the one definition in their file: 1; call lines not split by definition: 0"));
    let json = json_of(&repo.search(&["dup", "--json"]));
    assert_eq!(json["definitions"]["count"], 2);
}

#[test]
fn the_clash_note_counts_fitting_and_failing_call_lines_past_the_stored_line_cap() {
    let repo = SearchRepo::new();
    // Use several files so each fits the parse bounds but the calls exceed
    // the 10,000 stored-line quota shared by the files.
    let calls = "    capped_clash();\n    capped_clash(); other.capped_clash();\n".repeat(1_700);
    for path in ["a.rs", "b.rs", "c.rs"] {
        repo.write(
            path,
            format!("fn capped_clash() {{}}\nfn run() {{\n{calls}}}\n"),
        );
    }
    repo.track_all();

    let run = repo.search(&["capped_clash"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(
        run.lines()
            .into_iter()
            .find(|line| line.starts_with("note: ")),
        Some(
            "note: 3 definitions of capped_clash; call lines assigned to the one definition in their file: 5100; call lines not split by definition: 5100"
        )
    );
}

#[test]
fn a_method_and_an_imported_free_function_of_one_name_split_only_the_self_calls() {
    let repo = SearchRepo::new();
    repo.write(
        "a/method.rs",
        "use crate::free::dup;\nstruct Bag;\nimpl Bag {\n    fn\n    dup(&self) {}\n    fn run(&self) {\n        self.dup();\n        self.dup(); self.dup();\n        self.dup();\n        Self::dup(self);\n        dup();\n        dup();\n    }\n}\n",
    );
    repo.write("b/free.rs", "pub fn dup() {}\n");
    repo.track_all();

    for flags in [vec!["dup"], vec!["dup", "-C", "1"]] {
        let run = repo.search(&flags);
        assert_eq!(run.code, 0, "{}", run.stderr);
        assert!(run.lines().contains(&"note: 2 definitions of dup; call lines assigned to the one definition in their file: 4; call lines not split by definition: 2"), "{}", run.stdout);
        assert!(
            run.stdout
                .contains("a/method.rs:7: [run] (def 5) self.dup();\n"),
            "{}",
            run.stdout
        );
        assert!(
            run.stdout
                .contains("a/method.rs:10: [run] (def 5) Self::dup(self);\n"),
            "{}",
            run.stdout
        );
        assert!(
            run.stdout.contains("a/method.rs:11: [run] dup();\n"),
            "{}",
            run.stdout
        );
        assert!(
            run.stdout.contains("a/method.rs:12: [run] dup();\n"),
            "{}",
            run.stdout
        );
    }
    let json = json_of(&repo.search(&["dup", "--json"]));
    let method = json["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|file| file["path"] == "a/method.rs")
        .unwrap();
    let calls: Vec<&Value> = method["occurrences"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|occurrence| occurrence["role"] == "call")
        .collect();
    assert_eq!(calls.len(), 6, "{json}");
    for occurrence in calls {
        let line = occurrence["line"].as_u64().unwrap();
        if (7..=10).contains(&line) {
            assert_eq!(occurrence["def_line"], 5, "{json}");
        } else {
            assert!(occurrence.get("def_line").is_none(), "{json}");
        }
    }
}

#[test]
fn two_typescript_definitions_of_one_name_print_the_same_note() {
    let repo = SearchRepo::new();
    repo.write("a/one.ts", "export function dup(): void {}\n");
    repo.write("b/two.ts", "export const dup = () => 1;\n");
    repo.track_all();
    let run = repo.search(&["dup"]);
    assert_eq!(run.code, 0);
    let lines = run.lines();
    assert!(
        lines.contains(&"def a/one.ts:1-1: export function dup(): void {}"),
        "{}",
        run.stdout
    );
    assert!(lines.contains(&"def b/two.ts:1-1: export const dup = () => 1;"));
    assert!(lines.contains(&"note: 2 definitions of dup; calls are not split by definition"));
}

#[test]
fn a_typescript_call_names_the_exported_arrow_definition_in_its_file() {
    let repo = SearchRepo::new();
    repo.write("a/one.ts", "export function dup(): void {}\n");
    repo.write("b/two.ts", "export const dup = () => 1;\ndup();\n");
    repo.track_all();

    let run = repo.search(&["dup"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.lines().contains(&"b/two.ts:2: [top] (def 1) dup();"),
        "{}",
        run.stdout
    );
    assert!(
        run.lines().contains(&"note: 2 definitions of dup; call lines assigned to the one definition in their file: 1; call lines not split by definition: 0"),
        "{}",
        run.stdout
    );
}

#[test]
fn search_lists_the_local_function_range_and_prints_its_body_only_when_unique() {
    let repo = SearchRepo::new();
    let body = "  const target = () => {\n    return 42;\n  };\n";
    repo.write(
        "a.ts",
        format!("function run() {{\n{body}  target();\n}}\n"),
    );

    let plain = repo.search(&["target"]);
    assert_eq!(plain.code, 0, "{plain:?}");
    assert_eq!(plain.lines()[0], "def a.ts:2-4: const target = () => {");
    let def = repo.search(&["target", "--def"]);
    assert_eq!(def.code, 0, "{def:?}");
    assert!(
        def.stdout.starts_with(&format!("def a.ts:2-4:\n{body}")),
        "{def:?}"
    );
    assert!(def.stderr.is_empty(), "{def:?}");

    repo.write("b.ts", "export function target() {}\n");
    let plain = repo.search(&["target"]);
    let clash = repo.search(&["target", "--def"]);
    assert_eq!(clash.code, 0, "{clash:?}");
    assert_eq!(clash.stdout, plain.stdout);
    assert_eq!(
        clash.stderr,
        "skim search: --def prints no definition text: 2 definitions (needs exactly 1)\n"
    );
    assert!(
        clash.lines().contains(&"a.ts:5: [run] (def 2) target();"),
        "{clash:?}"
    );
    assert!(clash.stdout.contains("note: 2 definitions of target; call lines assigned to the one definition in their file: 1; call lines not split by definition: 0"));
}

#[test]
fn search_escapes_a_control_character_in_a_local_function_name() {
    let repo = SearchRepo::new();
    repo.write(
        "a.js",
        "function run() {\n  const hel\x7Fper = () => {};\n}\n",
    );

    let run = repo.search(&["-F", "hel\x7Fper"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(
        run.lines()[0],
        r"def a.js:2-2: const hel\x7Fper = () => {};"
    );
    assert!(!run.stdout.contains('\x7F'), "{run:?}");
}

#[test]
fn search_keeps_the_outer_holder_of_calls_inside_local_function_variables() {
    let repo = SearchRepo::new();
    repo.write(
        "a.ts",
        concat!(
            "function outer() {\n",
            "  const named = () => target();\n",
            "}\n",
            "test(() => {\n",
            "  const unnamed = () => target();\n",
            "});\n",
        ),
    );

    let run = repo.search(&["target"]);
    assert_eq!(run.code, 0, "{run:?}");
    assert!(
        run.lines()
            .contains(&"a.ts:2: [outer] const named = () => target();"),
        "{run:?}"
    );
    assert!(
        run.lines()
            .contains(&"a.ts:5: [top] const unnamed = () => target();"),
        "{run:?}"
    );
    let run = repo.search(&["target", "--json"]);
    assert_eq!(run.code, 0, "{run:?}");
    let json = json_of(&run);
    let [inside, callback] = json["files"][0]["occurrences"]
        .as_array()
        .unwrap()
        .as_slice()
    else {
        panic!("expected two calls: {json}");
    };
    assert_eq!(inside["line"], 2);
    assert_eq!(inside["role"], "call");
    assert_eq!(inside["holder"], "outer");
    assert_eq!(callback["line"], 5);
    assert_eq!(callback["role"], "call");
    assert_eq!(callback.get("holder"), Some(&Value::Null));
}

/// One file per language, each with a definition that spans several lines.
const SYMBOL_FIXTURES: [(&str, &str, &str); 6] = [
    (
        "a.rs",
        "launch_item",
        "// header\npub fn launch_item(a: u32) -> u32 {\n    a\n}\n",
    ),
    (
        "a.ts",
        "launchItem",
        "// header\nexport class Pool {\n  start(): void {}\n}\nexport function launchItem(a: number): number {\n  return a;\n}\n",
    ),
    (
        "a.py",
        "launch_item",
        "# header\ndef launch_item(a):\n    \"\"\"doc\"\"\"\n    return a\n",
    ),
    (
        "a.go",
        "LaunchItem",
        "package main\n\nfunc LaunchItem(a int) int {\n\treturn a\n}\n",
    ),
    (
        "A.java",
        "launchItem",
        "class A {\n    int launchItem(int a) {\n        return a;\n    }\n}\n",
    ),
    (
        "a.rb",
        "launch_item",
        "# header\ndef launch_item(a)\n  a\nend\n",
    ),
];

#[test]
fn each_definition_site_resolves_through_symbol_to_the_same_line_range() {
    for (file, name, source) in SYMBOL_FIXTURES {
        let repo = SearchRepo::new();
        repo.write(file, source);
        repo.track_all();
        let json = json_of(&repo.search(&[name, "--json"]));
        let sites = json["definitions"]["sites"].as_array().unwrap();
        assert_eq!(sites.len(), 1, "{file}: {json}");
        let first = sites[0]["first_line"].as_u64().unwrap() as usize;
        let end = sites[0]["end_line"].as_u64().unwrap() as usize;

        let mut cmd = repo.skim();
        cmd.arg(file).args(["--symbol", name]);
        let read = common::search_repo::finish(&mut cmd);
        assert_eq!(read.code, 0, "{file}: {}", read.stderr);
        let expected: Vec<&str> = source
            .lines()
            .skip(first - 1)
            .take(end - first + 1)
            .collect();
        assert_eq!(read.stdout.lines().collect::<Vec<_>>(), expected, "{file}");
        assert!(
            read.stderr.contains(&format!("lines {first}-{end} of")),
            "{file}: {}",
            read.stderr
        );
    }
}

// ============================================================================
// The word view
// ============================================================================

#[test]
fn default_words_find_capitals_that_a_single_name_does_not() {
    let repo = SearchRepo::new();
    repo.write("src/a.rs", "fn FetchData() {}\n");
    repo.track_all();

    let words = repo.search(&["fetch data"]);
    assert_eq!(words.code, 0, "{}", words.stderr);
    assert!(
        words.stdout.contains("fn FetchData() {}"),
        "{}",
        words.stdout
    );
    let name = repo.search(&["fetchData"]);
    assert_eq!(name.code, 1, "{}", name.stdout);
}

#[test]
fn default_words_check_the_limit_after_removing_common_words() {
    let repo = SearchRepo::new();
    let terms = "alpha bravo charlie delta echo foxtrot golf hotel india juliet kilo lima mike november oscar papa";
    repo.write("src/a.rs", format!("// {terms}\nfn oscar_papa() {{}}\n"));
    repo.track_all();

    let phrase = format!("the of in {terms}");
    let run = repo.search(&[&phrase]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(run.stdout.contains("fn oscar_papa() {}"), "{}", run.stdout);

    let over_limit = format!("{phrase} quebec");
    let run = repo.search(&[&over_limit]);
    assert_eq!(run.code, 2);
    assert_eq!(
        run.stderr,
        "skim search: at most 16 counted words; use -E for a longer pattern\n"
    );
}

#[test]
fn word_pages_are_slices_of_the_same_ranked_list_in_text_and_json() {
    let repo = SearchRepo::new();
    let expected = [
        "a.rs",
        "b.rs",
        "c.rs",
        "d.rs",
        "e.rs",
        "dense.md",
        "middle.md",
        "weak.rs",
    ];
    for (path, count) in expected.into_iter().zip([8, 7, 6, 5, 4, 3, 2, 1]) {
        // The last file holds the words inside other words: the new order
        // does not move it in front of the Markdown files.
        let line = if path == "weak.rs" {
            "// xfetch xdata\n"
        } else {
            "// fetch data\n"
        };
        repo.write(path, line.repeat(count));
    }
    repo.track_all();

    for (flags, start, end) in [
        (&[][..], 0, 8),
        (&["--limit", "3"][..], 0, 3),
        (&["--limit", "7"][..], 0, 7),
        (&["--offset", "5"][..], 5, 8),
    ] {
        let mut args = vec!["fetch data"];
        args.extend_from_slice(flags);
        let text = repo.search(&args);
        assert_eq!(text.code, 0, "{}", text.stderr);
        assert_eq!(word_headers(&text.stdout), expected[start..end]);

        args.push("--json");
        let json = json_of(&repo.search(&args));
        let files = json["files"].as_array().unwrap();
        assert_eq!(files.len(), end - start);
        assert_eq!(json["has_more"], end < expected.len());
        for (i, file) in files.iter().enumerate() {
            assert_eq!(file["path"], expected[start + i]);
            assert_eq!(file["rank"], start + i + 1);
        }
    }
}

#[test]
fn a_word_query_shows_the_best_declaration_before_earlier_comments() {
    let repo = SearchRepo::new();
    repo.write(
        "src/a.rs",
        "// fetch data\n// fetch data again\nfn fetch_data() {}\n",
    );
    repo.write("src/b.rs", "// fetch data\n".repeat(4));
    repo.track_all();

    let run = repo.search(&["fetch data"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(word_headers(&run.stdout), ["src/a.rs", "src/b.rs"]);
    assert!(!run.stdout.contains("\ndef src/a.rs:"), "{}", run.stdout);
    let lines: Vec<_> = run
        .lines()
        .into_iter()
        .filter(|line| line.starts_with("src/a.rs:"))
        .collect();
    assert_eq!(lines.len(), 2, "{}", run.stdout);
    assert!(lines[0].starts_with("src/a.rs:3: ") && lines[0].ends_with("fn fetch_data() {}"));
    assert_eq!(lines[1], "src/a.rs:1: [top] // fetch data");
    let value = json_of(&repo.search(&["fetch data", "--json"]));
    let file = &value["files"][0];
    assert_eq!(
        file["definition"],
        serde_json::json!({"name":"fetch_data", "line":3, "first_line":3, "end_line":3})
    );
    assert_eq!(file["occurrences"][0]["line"], 3);
    assert_eq!(file["occurrences"][1]["line"], 1);
}

#[test]
fn a_word_query_explains_a_comment_match_even_with_a_listed_name_line() {
    let repo = SearchRepo::new();
    repo.write("src/a.rs", "// fetch data\nfn fetch() {}\n");
    repo.track_all();

    let run = repo.search(&["fetch data"]);

    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.stdout
            .contains("\ndef src/a.rs:2-2: fetch, doc: data\nsrc/a.rs:1: [top] // fetch data\nsrc/a.rs:2: [fetch] fn fetch() {}\n"),
        "{}",
        run.stdout
    );
}

#[test]
fn word_query_reports_comment_and_docstring_limits_with_the_definition() {
    let cases = [
        (
            "src/a.rs",
            format!("// fetch data\n{}fn run() {{}}\n", "// text\n".repeat(40)),
        ),
        (
            "src/a.py",
            format!(
                "def run():\n    \"\"\"fetch data {}locksmith\"\"\"\n",
                " ".repeat(4_081)
            ),
        ),
    ];
    for (path, source) in cases {
        let repo = SearchRepo::new();
        repo.write(path, source);
        repo.track_all();
        let run = repo.search(&["fetch data lock"]);
        assert!(
            run.stdout.contains("doc: fetch, data [doc limited]"),
            "{}",
            run.stdout
        );
        assert!(!run.stderr.contains("doc limited"), "{}", run.stderr);
        let json = json_of(&repo.search(&["fetch data lock", "--json"]));
        let definition = &json["files"][0]["definition"];
        assert_eq!(definition["doc_limited"], true);
        assert_eq!(
            definition["doc_words"],
            serde_json::json!(["fetch", "data"])
        );
    }
}

#[test]
fn budgeted_definition_reports_a_limited_comment_even_with_a_name_match() {
    let repo = SearchRepo::new();
    repo.write(
        "src/a.rs",
        format!("{}fn fetch_data() {{}}\n", "// text\n".repeat(41)),
    );
    repo.track_all();
    let plain = repo.search(&["fetch data"]);
    assert!(
        plain.stdout.contains("fetch_data [doc limited]"),
        "{}",
        plain.stdout
    );
    let body = repo.search(&["fetch data", "--def", "--tokens", "800"]);
    assert!(
        body.stdout
            .contains("def src/a.rs:42-42: [doc limited]\nfn fetch_data() {}"),
        "{}",
        body.stdout
    );
}

#[test]
fn word_query_uses_unfiltered_name_words_to_rank_files() {
    let repo = SearchRepo::new();
    let text = "// from the fetch data\n\n";
    repo.write("src/a.rs", format!("{text}// from_the\n"));
    repo.write("src/b.rs", format!("{text}fn from_the() {{}}\n"));
    repo.track_all();
    let run = repo.search(&["from the fetch data", "--json"]);
    let value = json_of(&run);
    assert_eq!(value["files"][0]["path"], "src/b.rs");
    assert_eq!(value["files"][1]["path"], "src/a.rs");
    assert_eq!(
        value["files"][0]["word_counts"],
        value["files"][1]["word_counts"]
    );
    assert!(
        value["files"][0].get("definition").is_none(),
        "{}",
        run.stdout
    );
}

#[test]
fn word_query_json_lists_only_comment_words_in_query_order() {
    let repo = SearchRepo::new();
    repo.write("src/a.rs", "// Phone Number fetch phone\nfn fetch() {}\n");
    repo.track_all();

    let value = json_of(&repo.search(&["Number Phone fetch phone", "--json"]));

    assert_eq!(
        value["files"][0]["definition"],
        serde_json::json!({"name":"fetch", "line":2, "first_line":2, "end_line":2, "doc_words":["Number", "Phone"]})
    );
}

#[test]
fn default_words_list_a_name_that_whole_words_only_point_to() {
    let repo = SearchRepo::new();
    repo.write(
        "src/a.rs",
        "// fetch data\nstruct FetchData {\n    field: u8,\n}\n",
    );
    repo.track_all();

    let run = repo.search(&["-w", "fetch data"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(run.stdout.contains("src/a.rs  fetch=1 data=1\nsrc/a.rs:2: struct FetchData {\ndef src/a.rs:2-4: FetchData\nsrc/a.rs:1: [top] // fetch data\n"), "{}", run.stdout);
    let exact = json_of(&repo.search(&["-w", "fetch data", "--json"]));
    assert_eq!(
        exact["files"][0]["name_match"]["text"],
        "struct FetchData {"
    );
    assert_eq!(
        exact["files"][0]["occurrences"].as_array().unwrap().len(),
        1
    );

    let run = repo.search(&["fetch data"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.stdout
            .contains("src/a.rs:2: [FetchData] struct FetchData {"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout
            .contains("total: 2 lines in 1 file holds a word;"),
        "{}",
        run.stdout
    );
    let json = json_of(&repo.search(&["fetch data", "--json"]));
    let occurrences = json["files"][0]["occurrences"].as_array().unwrap();
    assert_eq!(occurrences.len(), 2);
    assert!(occurrences.iter().any(|hit| hit["line"] == 2));
}

#[test]
fn a_word_query_points_to_a_declaration_if_its_name_is_clipped() {
    let repo = SearchRepo::new();
    // The spell-alike comment fits. The name of the declaration does not.
    repo.write(
        "src/a.rs",
        format!("fn /* fetch_data */ {}fetch_data() {{}}\n", " ".repeat(320)),
    );
    repo.track_all();

    let run = repo.search(&["fetch data"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.stdout
            .contains("\ndef src/a.rs:1-1: fetch_data\nsrc/a.rs:1: "),
        "{}",
        run.stdout
    );
    let notice = "skim search: cut lines: skim FILE --mode full";
    assert_eq!(run.stderr.lines().filter(|line| *line == notice).count(), 1);
    let counted = repo.search(&["-F", "-c", "fetch_data"]);
    assert_eq!(counted.code, 0, "{counted:?}");
    assert_eq!(counted.stdout, "src/a.rs:1\n", "{counted:?}");
    assert!(!counted.stderr.contains(notice));
    let json = repo.search(&["fetch data", "--json"]);
    assert!(!json.stderr.contains(notice));
    let value = json.json(0);
    let file = &value["files"][0];
    assert_eq!(file["line_count"], 1);
    assert_eq!(file["occurrences_elided"], 0);
    let occurrence = &file["occurrences"].as_array().unwrap()[0];
    assert!(occurrence["text_truncated_bytes"].as_u64().unwrap() > 0);
}

#[test]
fn a_cut_context_line_gets_one_cut_notice() {
    let repo = SearchRepo::new();
    repo.write(
        "src/a.rs",
        format!(
            "// context {}\nfn run() {{ launch_worker(); }}\n",
            "x".repeat(350)
        ),
    );
    repo.track_all();
    let notice = "skim search: cut lines: skim FILE --mode full";
    let hit = repo.search(&["-F", "launch_worker"]);
    assert_eq!(hit.code, 0, "{hit:?}");
    assert!(hit.stdout.contains("src/a.rs:2:"), "{hit:?}");
    assert!(!hit.stdout.contains("…[+") && !hit.stderr.contains(notice));

    let context = repo.search(&["-F", "-C", "1", "launch_worker"]);
    assert_eq!(context.code, 0, "{context:?}");
    assert!(
        context
            .stdout
            .lines()
            .any(|line| line.starts_with("src/a.rs-1-") && line.contains("…[+")),
        "{context:?}"
    );
    assert_eq!(
        context
            .stderr
            .lines()
            .filter(|line| *line == notice)
            .count(),
        1
    );
}

#[test]
fn a_word_query_lists_the_files_that_hold_all_the_words_by_prior_then_count() {
    let repo = SearchRepo::new();
    repo.write("src/a.rs", "// alpha beta gamma\n");
    repo.write("src/f.rs", "// alpha beta gamma\n// alpha beta gamma\n");
    repo.write("docs/b.md", "alpha beta gamma\n");
    repo.write("tests/c.rs", "alpha\nbeta\ngamma\nalpha beta gamma\n");
    // Hits inside words only: no file of the new order.
    repo.write("src/d.rs", "xalpha xbeta\n");
    repo.track_all();
    let run = repo.search(&["alpha beta gamma"]);
    assert_eq!(run.code, 0);
    assert_eq!(
        word_headers(&run.stdout),
        ["src/f.rs", "src/a.rs", "tests/c.rs", "docs/b.md"],
        "source before tests before docs; more word hits first within a prior\n{}",
        run.stdout
    );
    assert!(!run.stdout.contains("note:"), "{}", run.stdout);
    assert!(run.stdout.contains("files: 4 hold all 3 words; 4 listed\n"));
}

/// skim#618: `-C`, `--all` and `--full` do not change the word view, so a
/// word query with one of them exits 2 with no result instead of printing the
/// same lines as the plain query.
#[test]
fn a_word_query_with_context_all_or_full_exits_2_and_prints_no_result() {
    let repo = SearchRepo::new();
    repo.write("src/a.rs", "fn one() {}\n// alpha beta\nfn two() {}\n");
    repo.track_all();
    let tail = "does not apply to the word view";
    for (args, flag) in [
        (&["-C", "2", "alpha beta"][..], "-C"),
        (&["-C2", "alpha beta"][..], "-C"),
        (&["--all", "alpha beta"][..], "--all"),
        (&["--full", "alpha beta"][..], "--full"),
    ] {
        let run = repo.search(args);
        assert_eq!(run.code, 2, "{args:?}");
        assert_eq!(run.stdout, "", "{args:?}");
        assert!(
            run.stderr
                .starts_with(&format!("skim search: {flag} {tail}")),
            "{args:?}: {}",
            run.stderr
        );
        let mut with_json = args.to_vec();
        with_json.push("--json");
        let run = repo.search(&with_json);
        assert_json_error(&format!("{with_json:?}"), &run);
        assert_eq!(
            json_of(&run)["error"]
                .as_str()
                .map(|m| m.starts_with(&format!("{flag} {tail}"))),
            Some(true),
            "{with_json:?}: {}",
            run.stdout
        );
    }
}

/// With `-F` the same words are one literal: the labelled view, where `-C`
/// still prints the lines around the match.
#[test]
fn a_fixed_string_with_spaces_keeps_its_context_lines() {
    let repo = SearchRepo::new();
    repo.write("src/a.rs", "fn one() {}\n// alpha beta\nfn two() {}\n");
    repo.track_all();
    let plain = repo.search(&["alpha beta"]);
    assert_eq!(plain.code, 0, "{}", plain.stderr);
    assert!(!plain.stdout.contains("fn one()"), "{}", plain.stdout);
    let run = repo.search(&["-F", "-C", "1", "alpha beta"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(run.stdout.contains("fn one()"), "{}", run.stdout);
    assert!(run.stdout.contains("fn two()"), "{}", run.stdout);
}

#[test]
fn a_word_query_lists_a_file_whose_name_holds_a_word_first_among_equals() {
    let repo = SearchRepo::new();
    repo.write("src/a.rs", "// alpha beta\n".repeat(20));
    repo.write("src/withAlpha.rs", "// alpha beta\n");
    repo.write("src/z.rs", "// alpha beta\n");
    // A hit inside a word: no file of the new order.
    repo.write("src/beta.rs", "// xalpha\n");
    repo.write("src/alpha.rs", "// neither word\n");
    repo.track_all();

    let run = repo.search(&["alpha beta"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(
        word_headers(&run.stdout),
        ["src/withAlpha.rs", "src/a.rs", "src/z.rs"],
        "the name tier precedes hit counts but adds no candidate: {}",
        run.stdout
    );
    let json = json_of(&repo.search(&["alpha beta", "--json"]));
    assert_eq!(json["files_with_all_words"], 3);
    assert_eq!(json["total_files"], 3);
    assert_eq!(json["files"][0]["path"], "src/withAlpha.rs");
    assert_eq!(json["files"][0]["words_matched"], 2);
    let scores: Vec<f64> = json["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["score"].as_f64().unwrap())
        .collect();
    assert!(scores.windows(2).all(|pair| pair[0] >= pair[1]));
}

#[test]
fn a_word_query_lists_the_definitions_that_listed_files_call_by_name() {
    let repo = SearchRepo::new();
    repo.write(
        "src/main.rs",
        "// alpha beta\nfn run() { read_alpha(); read_alpha(); }\n",
    );
    repo.write("src/defs.rs", "// alpha\npub fn read_alpha() {\n}\n");
    repo.track_all();
    let text = repo.search(&["alpha beta", "--limit", "1"]);
    assert_eq!(text.code, 0, "{}", text.stderr);
    assert!(text.stdout.contains("called: 1 definitions that the listed files call hold a query word (by name)\ndef src/defs.rs:2-3: read_alpha, called from src/main.rs:2\n"), "{}", text.stdout);
    assert_eq!(listed_paths(&text.stdout), ["src/main.rs"]);
    assert_eq!(word_headers(&text.stdout), ["src/main.rs"]);
    let run = repo.search(&["alpha beta", "--limit", "1", "--json"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let value = json_of(&run);
    assert_eq!(
        value["called_definitions"],
        serde_json::json!([
            {"name":"read_alpha", "path":"src/defs.rs", "line":2, "first_line":2, "end_line":3,
             "caller":{"path":"src/main.rs", "line":2}}
        ])
    );
    assert_eq!(value["files"].as_array().unwrap().len(), 1);
    assert_eq!(value["files"][0]["path"], "src/main.rs");
    assert_eq!(
        value["files"][0]["occurrences"].as_array().unwrap().len(),
        2
    );
    assert_eq!(value["parse"]["files"], 2);
}

#[test]
fn an_ignored_word_gives_no_name_to_the_called_block() {
    let repo = SearchRepo::new();
    repo.write(
        "src/main.rs",
        "// is the cache buffer\nfn run() { is_empty(); is_set(); read_cache(); }\n",
    );
    // `is_set` stands in a file with counted words, `is_empty` in one without.
    repo.write(
        "src/defs.rs",
        "// cache\npub fn is_set() {}\npub fn read_cache() {}\n",
    );
    repo.write("src/empty.rs", "pub fn is_empty() {}\n");
    repo.track_all();
    let args = ["is cache buffer", "--limit", "1"];

    let text = repo.search(&args);
    assert_eq!(text.code, 0, "{}", text.stderr);
    assert_eq!(listed_paths(&text.stdout), ["src/main.rs"]);
    assert!(
        text.stdout.contains(
            "called: 1 definitions that the listed files call hold a query word (by name)\n\
             def src/defs.rs:3-3: read_cache, called from src/main.rs:2\n"
        ),
        "{}",
        text.stdout
    );
    assert!(
        !text.stdout.contains("is_empty, called from")
            && !text.stdout.contains("is_set, called from"),
        "{}",
        text.stdout
    );

    let run = repo.search(&[args[0], args[1], args[2], "--json"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert_eq!(
        json_of(&run)["called_definitions"],
        serde_json::json!([
            {"name":"read_cache", "path":"src/defs.rs", "line":3, "first_line":3, "end_line":3,
             "caller":{"path":"src/main.rs", "line":2}}
        ])
    );
}

#[test]
fn a_called_name_with_an_ignored_and_a_counted_word_stays_in_the_block() {
    let repo = SearchRepo::new();
    repo.write(
        "src/main.rs",
        "// is the cache buffer\nfn run() { is_cache_empty(); }\n",
    );
    repo.write("src/defs.rs", "pub fn is_cache_empty() {}\n");
    repo.track_all();

    let text = repo.search(&["is cache buffer", "--limit", "1"]);
    assert_eq!(text.code, 0, "{}", text.stderr);
    assert!(
        text.lines()
            .contains(&"def src/defs.rs:1-1: is_cache_empty, called from src/main.rs:2"),
        "{}",
        text.stdout
    );
}

#[test]
fn a_second_spelling_of_a_counted_word_keeps_its_called_links() {
    let repo = SearchRepo::new();
    repo.write(
        "src/main.rs",
        "// Cache cache Buffer\nfn run() { read_cache(); }\n",
    );
    repo.write("src/defs.rs", "pub fn read_cache() {}\n");
    repo.track_all();

    let text = repo.search(&["Cache cache Buffer", "--limit", "1"]);
    assert_eq!(text.code, 0, "{}", text.stderr);
    assert!(
        text.lines()
            .contains(&"def src/defs.rs:1-1: read_cache, called from src/main.rs:2"),
        "{}",
        text.stdout
    );
}

#[test]
fn a_word_query_links_a_typescript_camel_case_call_to_an_exported_arrow_definition() {
    let repo = SearchRepo::new();
    repo.write("src/main.ts", "// beta\nreadAlpha();\n");
    repo.write("src/defs.ts", "export const readAlpha = () => 1;\n");
    repo.track_all();

    // The line match must admit the camel-case name before the name join.
    let text = repo.search(&["alpha beta", "-i", "--limit", "1"]);
    assert_eq!(text.code, 0, "{}", text.stderr);
    assert_eq!(word_headers(&text.stdout), ["src/main.ts"]);
    assert!(
        text.lines()
            .contains(&"def src/defs.ts:1-1: readAlpha, called from src/main.ts:2"),
        "{}",
        text.stdout
    );

    let run = repo.search(&["alpha beta", "-i", "--limit", "1", "--json"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    let value = json_of(&run);
    assert_eq!(
        value["called_definitions"],
        serde_json::json!([
            {"name":"readAlpha", "path":"src/defs.ts", "line":1, "first_line":1, "end_line":1,
             "caller":{"path":"src/main.ts", "line":2}}
        ])
    );
    assert_eq!(value["view"], "words");
    assert_eq!(value["files"].as_array().unwrap().len(), 1);
    assert_eq!(value["files"][0]["path"], "src/main.ts");
}

#[test]
fn hits_inside_words_count_as_hits_at_the_start_of_a_word_do() {
    let repo = SearchRepo::new();
    repo.write("a.rs", "fn xalpha() {\n    xbeta();\n}\n");
    repo.write("b.rs", "// xalpha\n// xbeta\n");
    repo.write("c.rs", "// xalpha only\n");

    let run = finish(repo.skim().args(["search", "alpha beta", "--json"]));
    assert_eq!(run.code, 0, "{}", run.stderr);
    let json = json_of(&run);
    assert_eq!(json["files_with_all_words"], 2);
    assert_eq!(json["total_files"], 3);
    assert_eq!(json["total_lines"], 5);
    let paths: Vec<&str> = json["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["a.rs", "b.rs", "c.rs"]);
}

#[test]
fn a_word_query_with_fewer_than_three_full_files_adds_files_with_fewer_words() {
    let repo = SearchRepo::new();
    repo.write("src/a.rs", "alpha beta gamma\n");
    repo.write("docs/b.md", "alpha beta gamma\n");
    repo.write("src/d.rs", "alpha beta\n");
    repo.write("src/e.rs", "alpha\n");
    repo.track_all();
    let run = repo.search(&["alpha beta gamma"]);
    assert_eq!(run.code, 0);
    assert!(
        run.stdout.contains(
            "note: only 2 files hold all 3 words; files with fewer words follow (most words first)\n"
        ),
        "{}",
        run.stdout
    );
    let headers = word_headers(&run.stdout);
    assert_eq!(headers.len(), 4, "{}", run.stdout);
    let at = |name: &str| headers.iter().position(|h| h == name).unwrap();
    assert!(at("src/a.rs") < at("src/d.rs") && at("docs/b.md") < at("src/d.rs"));
    assert!(at("src/d.rs") < at("src/e.rs"), "most words first");
}

// ============================================================================
// The root
// ============================================================================

#[test]
fn a_query_from_a_subfolder_prints_the_root_once_on_stderr() {
    let repo = launch_repo();
    let sub = repo.root().join("src");
    let run = repo.search_in(&sub, &["-l", "launch_worker"]);
    assert_eq!(run.code, 0);
    let notice = format!(
        "skim search: searching \"{}\" (the repository that holds the current folder)\n",
        repo.canonical_root().display()
    );
    assert_eq!(run.stderr.matches(&notice).count(), 1, "{}", run.stderr);
    // The whole repository is searched, not the subfolder.
    assert!(run.stdout.lines().any(|l| l == "notes.txt"));

    // No notice when the working folder is the root, or when --root is given.
    let at_root = repo.search(&["-l", "launch_worker"]);
    assert!(!at_root.stderr.contains("searching"), "{}", at_root.stderr);
    let explicit = repo.search_in(&sub, &["-l", "launch_worker", "--root", "."]);
    assert!(
        !explicit.stderr.contains("searching"),
        "{}",
        explicit.stderr
    );
    assert!(!explicit.stdout.lines().any(|l| l == "notes.txt"));
}

#[test]
fn the_filesystem_root_is_not_searched_without_dash_dash_root() {
    let repo = launch_repo();
    let run = repo.search_in(std::path::Path::new("/"), &["launch_worker"]);
    assert_eq!(run.code, 2);
    assert_eq!(run.stdout, "");
    assert!(
        run.stderr.contains("refusing to search /"),
        "{}",
        run.stderr
    );
}

/// A repository whose token sits only in the tracked hidden file `src/.env`.
/// The walk skips a hidden file, so only the git index lists it.
fn hidden_token_repo() -> SearchRepo {
    let repo = SearchRepo::new();
    repo.write("src/lib.rs", "pub fn plain() {}\n");
    repo.write("src/.env", "TOKEN=zq7needle\n");
    repo.track_all();
    repo
}

/// A `GIT_CEILING_DIRECTORIES` value of `count` absolute entries.
#[cfg(unix)]
fn ceiling_entries(count: usize) -> std::ffi::OsString {
    std::env::join_paths((0..count).map(|n| format!("/no-such-ceiling/{n}"))).unwrap()
}

#[cfg(unix)]
#[test]
fn ceiling_entries_past_the_bound_print_their_exact_count_for_an_explicit_root() {
    let repo = hidden_token_repo();
    let explicit_root_with = |entries: usize| {
        let mut cmd = repo.skim();
        cmd.env("GIT_CEILING_DIRECTORIES", ceiling_entries(entries))
            .args(["search", "-l", "--root", "src", "zq7needle"]);
        finish(&mut cmd)
    };

    // At the bound every entry is read, and the index lists the hidden file.
    let at_bound = explicit_root_with(64);
    assert_eq!(at_bound.code, 0, "{}", at_bound.stderr);
    assert!(
        !at_bound.stderr.contains("GIT_CEILING_DIRECTORIES"),
        "{}",
        at_bound.stderr
    );
    assert_eq!(at_bound.stdout, ".env\n");

    // One entry past the bound: the walk does not go up, the hidden file is
    // not listed, and the note says how many entries were dropped.
    let over = explicit_root_with(65);
    assert_eq!(over.code, 1, "{}", over.stderr);
    let note = "skim search: GIT_CEILING_DIRECTORIES has 65 entries; \
                the search reads the first 64 and drops 1.";
    assert!(over.stderr.contains(note), "{}", over.stderr);
    assert_eq!(over.stderr.matches("GIT_CEILING_DIRECTORIES").count(), 1);
}

#[cfg(unix)]
#[test]
fn ceiling_entries_past_the_bound_print_their_exact_count_for_the_implicit_root() {
    let repo = hidden_token_repo();
    let mut cmd = repo.skim();
    cmd.current_dir(repo.root().join("src"))
        .env("GIT_CEILING_DIRECTORIES", ceiling_entries(70))
        .args(["search", "-l", "zq7needle"]);
    let run = finish(&mut cmd);

    assert_eq!(run.code, 1, "{}", run.stderr);
    assert!(
        run.stderr
            .contains("has 70 entries; the search reads the first 64 and drops 6."),
        "{}",
        run.stderr
    );
}

#[test]
fn a_repository_with_no_head_file_exits_2_for_an_explicit_root_below_it() {
    let repo = hidden_token_repo();
    fs::remove_file(repo.root().join(".git/HEAD")).unwrap();

    let run = repo.search(&["--root", "src", "zq7needle"]);
    assert_eq!(run.code, 2, "{}", run.stderr);
    assert_eq!(run.stdout, "");
    assert!(
        run.stderr
            .starts_with("skim search: cannot read the repository"),
        "{}",
        run.stderr
    );
    assert!(run.stderr.contains("HEAD"), "{}", run.stderr);

    // With --json the error is on stdout, as for every other exit 2.
    let json = repo.search(&["--root", "src", "--json", "zq7needle"]);
    assert_eq!(json.code, 2, "{}", json.stderr);
    let error = json_of(&json);
    assert!(error["error"].as_str().is_some_and(|m| m.contains("HEAD")));

    // The top of the same repository gives the same exit code.
    let top = repo.search(&["zq7needle"]);
    assert_eq!(top.code, 2, "{}", top.stderr);
    assert_eq!(top.stdout, "");
}

#[test]
fn a_tracked_file_that_became_a_folder_is_counted_as_vanished() {
    let repo = SearchRepo::new();
    repo.write("ok.txt", "needle\n");
    repo.write("was_a_file.txt", "needle\n");
    repo.track_all();
    fs::remove_file(repo.root().join("was_a_file.txt")).unwrap();
    fs::create_dir(repo.root().join("was_a_file.txt")).unwrap();

    let run = repo.search(&["needle", "--json"]);

    assert_eq!(run.code, 0, "{}", run.stderr);
    let json = json_of(&run);
    assert_eq!(json["left_out"]["vanished"], 1);
    assert_eq!(json["searched_files"], 1);
}

// ============================================================================
// The command that a usage error prints (#748)
// ============================================================================

/// The files of the reported wrong commands, with one hit each.
#[cfg(unix)]
fn usage_repo() -> SearchRepo {
    let repo = SearchRepo::new();
    repo.write("src/server.ts", "export type ProviderDeps = {};\n");
    repo.write(
        "src/config.ts",
        "const gemini = 1;\nuse(gemini);\nuse(gemini);\n",
    );
    repo.write("test/server.test.ts", "tmuxHandler(ProviderDeps);\n");
    repo.write("test/poll.ts", "// the poll has a deadline\n");
    repo.write(
        "docs/notes.md",
        "ProviderDeps, tmuxHandler, poll deadline\n",
    );
    repo.track_all();
    repo
}

/// Run the wrong `args` in `dir`, check the refusal, and return the command
/// that it prints with the result of that command in each shell.
#[cfg(unix)]
fn corrected(repo: &SearchRepo, dir: &std::path::Path, args: &[&str]) -> (String, Run) {
    let refused = repo.search_in(dir, args);
    assert_eq!(refused.code, 2, "{args:?}: {refused:?}");
    assert_eq!(refused.stdout, "", "{args:?}");
    assert_eq!(refused.stderr.lines().count(), 1, "{args:?}: {refused:?}");
    let command = printed_command(&refused.stderr)
        .unwrap_or_else(|| panic!("{args:?}: no command in {}", refused.stderr))
        .to_owned();
    let run = run_in_shells(&command, dir, repo.home());
    (command, run)
}

#[cfg(unix)]
#[test]
fn a_usage_error_prints_one_command_that_gives_the_wanted_result() {
    let repo = usage_repo();
    let cases: [(&[&str], &str, &str); 10] = [
        (
            &["-l", "-E", "Provider.*|openSync\\(", "src"],
            "skim search -l -E 'Provider.*|openSync\\(' -g 'src/**'",
            "src/server.ts\n",
        ),
        (
            &["-E", "ProviderDeps|x\\.js", "-l", "test", "src"],
            "skim search -E 'ProviderDeps|x\\.js' -l -g 'test/**' -g 'src/**'",
            "src/server.ts\ntest/server.test.ts\n",
        ),
        (
            &["-E", "Ollama|type ProviderDeps", "src/server.ts", "-l"],
            "skim search -E 'Ollama|type ProviderDeps' -g src/server.ts -l",
            "src/server.ts\n",
        ),
        (
            &["gemini", "-g", "src/config.ts", "--all", "-c"],
            "skim search gemini -g src/config.ts -c",
            "src/config.ts:3\n",
        ),
        (
            &["gemini", "-lC3"],
            "skim search gemini -l",
            "src/config.ts\n",
        ),
        (
            &["ProviderDeps", ".", "-l"],
            "skim search ProviderDeps -l",
            "docs/notes.md\nsrc/server.ts\ntest/server.test.ts\n",
        ),
        (
            &["ProviderDeps", "src", "test", "-g", "!*.test.ts", "-l"],
            "skim search ProviderDeps -g 'src/**' -g 'test/**' -g '!*.test.ts' -l",
            "src/server.ts\n",
        ),
        (
            &["ProviderDeps", "src", "-g", "*.ts", "-l"],
            "skim search ProviderDeps --root src -g '*.ts' -l",
            "server.ts\n",
        ),
        (
            &["-l", "ProviderDeps", "--mode=structure", "src"],
            "skim search -l ProviderDeps -g 'src/**'",
            "src/server.ts\n",
        ),
        (
            &["-l", "--", "ProviderDeps", "src"],
            "skim search -l -g 'src/**' -- ProviderDeps",
            "src/server.ts\n",
        ),
    ];
    for (args, want, stdout) in cases {
        let (command, run) = corrected(&repo, repo.root(), args);
        assert_eq!(command, want, "{args:?}");
        assert_eq!(run.code, 0, "{command}: {run:?}");
        assert_eq!(run.stdout, stdout, "{command}");
    }
}

#[cfg(unix)]
#[test]
fn a_corrected_word_query_or_budget_flag_says_what_changed() {
    let repo = usage_repo();
    for (args, want, file) in [
        (
            &["poll deadline", "-g", "test/**", "-c"][..],
            "; without -l and -c, the word view ranks the files that hold the words; \
             run: skim search 'poll deadline' -g 'test/**'\n",
            "test/poll.ts",
        ),
        (
            &["tmuxHandler", "-g", "*.test.ts", "--max-lines", "450"],
            "; --limit N lists fewer files; run: skim search tmuxHandler -g '*.test.ts'\n",
            "test/server.test.ts",
        ),
    ] {
        let refused = repo.search(args);
        assert!(refused.stderr.ends_with(want), "{}", refused.stderr);
        let (command, run) = corrected(&repo, repo.root(), args);
        assert_eq!(run.code, 0, "{command}: {run:?}");
        assert!(run.stdout.contains(file), "{command}: {}", run.stdout);
        assert!(!run.stdout.contains("docs/"), "{command}: {}", run.stdout);
    }
}

#[cfg(unix)]
#[test]
fn a_word_definition_query_adds_the_default_budget_to_the_corrected_command() {
    let repo = SearchRepo::new();
    repo.write("src/lib.rs", "fn glaze_pot() {}\n");
    let (command, run) = corrected(&repo, repo.root(), &["--def", "--", "glaze pot"]);
    assert_eq!(command, "skim search --def --tokens 1500 -- 'glaze pot'");
    assert_eq!(run.code, 0, "{command}: {run:?}");
    assert!(run.stdout.contains("src/lib.rs"), "{command}: {run:?}");
}

#[cfg(unix)]
#[test]
fn a_list_flag_and_a_budget_keep_the_view_that_fits_the_pattern() {
    let repo = SearchRepo::new();
    repo.write("src/lib.rs", "fn glaze_pot() {}\n");
    for (args, want, stdout) in [
        (
            &["glaze_pot", "-l", "--tokens", "450"][..],
            "skim search glaze_pot -l",
            "src/lib.rs\n",
        ),
        (
            &["glaze_pot", "-c", "--tokens=450"][..],
            "skim search glaze_pot -c",
            "src/lib.rs:1\n",
        ),
        (
            &["glaze pot", "-l", "--tokens=450"][..],
            "skim search 'glaze pot' -l",
            "src/lib.rs\n",
        ),
    ] {
        let (command, run) = corrected(&repo, repo.root(), args);
        assert_eq!(command, want);
        assert_eq!(run.code, 0, "{command}: {run:?}");
        assert_eq!(run.stdout, stdout, "{command}");
    }
    for (args, want) in [
        (
            &["glaze pot", "-c", "--tokens=450"][..],
            "skim search 'glaze pot' --tokens=450",
        ),
        (
            &["glaze pot", "-l", "--def", "--tokens=450"],
            "skim search 'glaze pot' --def --tokens=450",
        ),
    ] {
        let (command, run) = corrected(&repo, repo.root(), args);
        assert_eq!(command, want);
        assert_eq!(run.code, 0, "{command}: {run:?}");
        assert!(run.stdout.contains("src/lib.rs"), "{command}: {run:?}");
    }
}

#[cfg(unix)]
#[test]
fn a_corrected_path_outside_the_repository_or_below_a_subfolder_finds_its_files() {
    let repo = usage_repo();
    let other = SearchRepo::new();
    other.write("lane/ctx/plan.md", "TP-124 is open\n");
    let folder = other.canonical_root().join("lane/ctx");
    let folder = folder.to_str().expect("utf-8 path");
    let file = format!("{folder}/plan.md");
    let src = repo.root().join("src");

    for (dir, args, want) in [
        (
            repo.root(),
            vec!["TP-124", folder, "-l"],
            format!("skim search TP-124 --root {folder} -l"),
        ),
        (
            repo.root(),
            vec!["TP-124", &file, "-l"],
            format!("skim search TP-124 --root {folder} -g /plan.md -l"),
        ),
    ] {
        let (command, run) = corrected(&repo, dir, &args);
        assert_eq!(command, want);
        assert_eq!(run.stdout, "plan.md\n", "{command}: {run:?}");
    }

    // The filter is relative to the repository, not to the folder.
    let (command, run) = corrected(&repo, &src, &["ProviderDeps", "../test", "server.ts", "-l"]);
    assert_eq!(
        command,
        "skim search ProviderDeps -g 'test/**' -g src/server.ts -l"
    );
    assert_eq!(
        run.stdout, "src/server.ts\ntest/server.test.ts\n",
        "{run:?}"
    );
}

/// Names and patterns with each character that a shell or a glob reads.
#[cfg(unix)]
#[test]
fn a_corrected_command_gives_the_shell_the_exact_arguments() {
    const NAMES: [&str; 12] = [
        "two words",
        "it's",
        "a\"b",
        "$HOME",
        "`touch pwned`",
        "$(touch pwned)",
        "a;touch pwned",
        "back\\slash",
        "[x]{a,b}*?",
        "!bang",
        "~tilde",
        "=cat",
    ];
    let repo = SearchRepo::new();
    for name in NAMES {
        repo.write(&format!("{name}/in.txt"), format!("needle <{name}>\n"));
        repo.write(&format!("top {name}"), format!("needle <{name}>\n"));
    }
    repo.write("xa/in.txt", "needle in another folder\n");
    repo.track_all();

    for name in NAMES {
        let hit = format!("needle <{name}>");
        for path in [name.to_owned(), format!("top {name}")] {
            let (command, run) = corrected(&repo, repo.root(), &["-F", &hit, &path]);
            assert_eq!(run.code, 0, "{command}: {run:?}");
            // `needle` alone is in every file, so the filter does the work.
            let (command, run) = corrected(&repo, repo.root(), &["needle", &path, "-l"]);
            let file = if path == name {
                format!("{name}/in.txt\n")
            } else {
                format!("{path}\n")
            };
            assert_eq!(run.stdout, file, "{command}: {run:?}");
        }
    }
    assert!(!repo.root().join("pwned").exists(), "a shell ran a name");
}

#[cfg(unix)]
#[test]
fn a_usage_error_without_a_safe_command_keeps_its_text() {
    let repo = usage_repo();
    repo.write(".gitignore", "build/\n");
    repo.write("build/out.ts", "ProviderDeps\n");
    repo.write("line\nend/a.ts", "ProviderDeps\n");
    repo.write("esc\u{1b}[31m/a.ts", "ProviderDeps\n");
    std::fs::create_dir(repo.root().join("empty")).expect("folder");
    repo.track_all();

    let home = repo.home().to_str().expect("utf-8 path").to_owned();
    let home_file = format!("{home}/list.txt");
    fs::write(&home_file, "ProviderDeps\n").expect("write");
    let outside = tempfile::tempdir().expect("temp dir");
    fs::write(outside.path().join("o.ts"), "ProviderDeps\n").expect("write");
    let outside = outside.path().to_str().expect("utf-8 path");
    let cases: [&[&str]; 20] = [
        // One command cannot cover the repository and a folder outside it.
        &["ProviderDeps", ".", outside],
        &["ProviderDeps", outside, "src"],
        // Not a path: a word of the pattern.
        &["ProviderDeps", "gemini"],
        &["ProviderDeps", "src", "gemini"],
        // No file that the search reads.
        &["ProviderDeps", "empty"],
        &["ProviderDeps", "src/server.ts", "-g", "!server.ts"],
        &["ProviderDeps", "src/server.ts", "-t", "rust"],
        // No text that is safe to paste.
        &["ProviderDeps", "line\nend"],
        &["ProviderDeps", "esc\u{1b}[31m"],
        &["Provider\nDeps", "src"],
        // Two filters that keep files would add up.
        &["ProviderDeps", "src", "-g", "test/**"],
        &["ProviderDeps", "src", "test", "-g", "*.ts"],
        // The home folder is a broad root for one file.
        &["ProviderDeps", &home_file],
        // The user must choose.
        &["-l", "-c", "ProviderDeps"],
        &["ProviderDeps", "-n", "20"],
        &["ProviderDeps", "--tokens", "gemini"],
        &["--bogus", "ProviderDeps", "src"],
        // Still a wrong query.
        &["-E", "(", "src"],
        &["", "src"],
        &["ProviderDeps", "src", "-t", "nosuchtype"],
    ];
    for args in cases {
        let run = repo.search(args);
        assert_eq!(run.code, 2, "{args:?}: {run:?}");
        assert_eq!(run.stdout, "", "{args:?}");
        assert!(!run.stderr.contains("run: "), "{args:?}: {}", run.stderr);
    }
}

#[cfg(unix)]
#[test]
fn a_usage_error_under_json_holds_the_same_command() {
    let repo = usage_repo();
    let run = repo.search(&["ProviderDeps", "src", "--json"]);
    assert_json_error("a path after the pattern", &run);
    let error = json_of(&run)["error"].as_str().expect("text").to_owned();
    assert_eq!(run.stderr, format!("skim search: {error}\n"));
    let command = printed_command(&error).expect("a command");
    assert_eq!(command, "skim search ProviderDeps -g 'src/**' --json");
    let run = run_in_shells(command, repo.root(), repo.home());
    assert_eq!(run.code, 0, "{run:?}");
    assert_eq!(json_of(&run)["query"], "ProviderDeps");
}

#[test]
fn protected_word_view_keeps_name_and_comment_in_one_file() {
    let repo = SearchRepo::new();
    repo.write(
        "src/dispatch.rs",
        "fn transport_retry() {}\n\n// transport retry jitter\nfn diagnostic() {}\n",
    );
    repo.track_all();

    let text = repo.search(&["transport retry jitter"]);
    assert!(
        text.stdout
            .contains("src/dispatch.rs:1: [transport_retry] fn transport_retry() {}"),
        "{}",
        text.stdout
    );
    assert!(
        text.stdout
            .contains("diagnostic, doc: transport, retry, jitter"),
        "{}",
        text.stdout
    );
    let json = json_of(&repo.search(&["transport retry jitter", "--json"]));
    assert_eq!(json["files"][0]["occurrences"][0]["line"], 1);
    assert_eq!(json["files"][0]["definition"]["name"], "diagnostic");
    assert_eq!(json["files"][0]["name_match"]["name"], "transport_retry");
}

#[test]
fn protected_word_budget_does_not_charge_the_base_name_for_a_comment_omission() {
    let repo = SearchRepo::new();
    repo.write(
        "dispatch.rs",
        "pub fn transport_retry() {}\n\n// transport retry jitter\npub fn diagnostic() {}\n",
    );
    repo.track_all();
    let text = repo.search(&["transport retry jitter", "--def", "--tokens", "60"]);
    assert!(
        text.stdout.contains("\npub fn transport_retry() {}\n"),
        "{}",
        text.stdout
    );
    assert!(budget_tokens(&text.stdout) <= 60);
    assert!(
        text.stderr.contains("dispatch.rs:4-4 diagnostic"),
        "{}",
        text.stderr
    );
    let tiny = repo.search(&["transport retry jitter", "--def", "--tokens", "1"]);
    assert_eq!(tiny.stdout, text.stdout);
    assert!(
        tiny.stderr.contains("dispatch.rs:4-4 diagnostic"),
        "{}",
        tiny.stderr
    );
}

#[test]
fn protected_word_view_keeps_the_two_full_lines_before_a_partial_heading() {
    let repo = SearchRepo::new();
    repo.write(
        "guide.md",
        "# transport retry\n\ntransport retry jitter one\ntransport retry jitter two\n",
    );
    repo.track_all();

    let json = json_of(&repo.search(&["transport retry jitter", "--json"]));
    assert_eq!(json["files"][0]["occurrences"][0]["line"], 3);
    assert_eq!(json["files"][0]["occurrences"][1]["line"], 4);
}

#[test]
fn protected_word_budget_prefers_both_source_names_before_the_comment() {
    let repo = SearchRepo::new();
    repo.write("src/a.rs", "// jitter\n\nfn transport_retry_first() {}\n");
    repo.write("src/b.rs", "// jitter\n\nfn transport_retry_second() {}\n");
    repo.write(
        "tests/check.rs",
        "// transport retry jitter\nfn diagnostic() {}\n",
    );
    repo.write(
        "generated.rs",
        "// @generated\n// transport retry jitter\n\nfn ignored() {}\n",
    );
    repo.track_all();

    let run = repo.search(&["transport retry jitter", "--def", "--tokens", "500"]);
    let bodies: Vec<_> = run
        .stdout
        .lines()
        .filter(|line| line.starts_with("fn "))
        .collect();
    assert_eq!(
        bodies,
        [
            "fn transport_retry_first() {}",
            "fn transport_retry_second() {}",
            "fn diagnostic() {}"
        ],
        "{}",
        run.stdout
    );
}

#[test]
fn protected_word_budget_reports_long_definition_and_prints_a_short_one() {
    let repo = SearchRepo::new();
    repo.write(
        "dispatch.rs",
        format!(
            "fn transport_retry_jitter() {{\n{}}}\nfn transport_retry() {{}}\n",
            "    // filler\n".repeat(205)
        ),
    );
    repo.track_all();

    let run = repo.search(&["transport retry jitter", "--def", "--tokens", "250"]);
    assert!(
        run.stdout.contains("\nfn transport_retry() {}\n"),
        "{}",
        run.stdout
    );
    assert!(
        run.stderr
            .contains("dispatch.rs:1-207 transport_retry_jitter"),
        "{}",
        run.stderr
    );
}

#[test]
fn protected_word_budget_tries_the_next_name_and_lists_omissions_at_one_token() {
    let repo = SearchRepo::new();
    repo.write(
        "a.rs",
        format!(
            "fn transport_retry_jitter() {{\n{}}}\n",
            "    consume(17892, 89324, 45651);\n".repeat(100)
        ),
    );
    repo.write("b.rs", "fn transport_retry() {}\n");
    repo.track_all();

    let run = repo.search(&["transport retry jitter", "--def", "--tokens", "130"]);
    assert!(
        run.stdout.contains("\nfn transport_retry() {}\n"),
        "{}",
        run.stdout
    );
    let tiny = repo.search(&["transport retry jitter", "--def", "--tokens", "1"]);
    assert!(
        tiny.stderr.contains("a.rs:1-102 transport_retry_jitter"),
        "{}",
        tiny.stderr
    );
    assert!(
        tiny.stderr.contains("b.rs:1-1 transport_retry"),
        "{}",
        tiny.stderr
    );
}

#[test]
fn protected_word_budget_keeps_the_file_list_for_a_weak_comment() {
    let repo = SearchRepo::new();
    repo.write("dispatch.rs", "// transport\nfn diagnostic() {}\n");
    repo.track_all();

    let run = repo.search(&["transport retry jitter", "--def", "--tokens", "500"]);
    assert!(
        run.stdout.contains("dispatch.rs  transport=1"),
        "{}",
        run.stdout
    );
    assert!(
        !run.stdout.contains("\nfn diagnostic() {}\n"),
        "{}",
        run.stdout
    );
}

#[test]
fn protected_word_budget_keeps_the_source_name_before_a_generated_comment() {
    let repo = SearchRepo::new();
    repo.write("src/dispatch.rs", "pub fn transport_retry() {}\n");
    repo.write(
        "generated.rs",
        "// @generated\n// transport retry jitter\npub fn generated_helper() {}\n",
    );
    repo.track_all();

    let run = repo.search(&["transport retry jitter", "--def", "--tokens", "300"]);
    let bodies: Vec<_> = run
        .stdout
        .lines()
        .filter(|line| line.starts_with("pub fn "))
        .collect();
    assert_eq!(
        bodies,
        [
            "pub fn transport_retry() {}",
            "pub fn generated_helper() {}"
        ],
        "{}",
        run.stdout
    );
}

#[test]
fn corrected_body_tiers_try_equal_names_before_a_smaller_comment() {
    let repo = SearchRepo::new();
    repo.write("a.rs", "// jitter\n\nfn transport_retry_first() {}\n");
    repo.write(
        "b.rs",
        format!(
            "// jitter\n\nfn transport_retry_second() {{\n{}}}\n",
            "    consume(17892, 89324, 45651);\n".repeat(12)
        ),
    );
    repo.track_all();
    let full = repo.search(&["transport retry jitter", "--def", "--tokens", "1000"]);
    let n = (budget_tokens(&full.stdout) + 12).to_string();
    repo.write(
        "c.rs",
        "// transport retry jitter\nfn diagnostic() { refresh(17892, 89324, 45651); }\n",
    );
    let run = repo.search(&["transport retry jitter", "--def", "--tokens", &n]);
    assert!(
        run.stdout.contains("\nfn transport_retry_first() {}\n"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("\nfn transport_retry_second() {"),
        "{}",
        run.stdout
    );
    assert!(run.stderr.contains("c.rs:2-2 diagnostic"), "{}", run.stderr);
}

#[test]
fn corrected_body_tiers_keep_equal_comments_in_file_order() {
    let repo = SearchRepo::new();
    repo.write("a.rs", "\n\n// transport retry jitter\nfn alpha() {}\n");
    repo.write("b.rs", "// transport retry jitter\nfn beta() {}\n");
    repo.track_all();
    let run = repo.search(&["transport retry jitter", "--def", "--tokens", "500"]);
    let lines: Vec<_> = run
        .stdout
        .lines()
        .filter(|line| line.starts_with("fn "))
        .collect();
    assert_eq!(lines, ["fn alpha() {}", "fn beta() {}"], "{}", run.stdout);
}

#[test]
fn corrected_body_tiers_accept_two_of_three_counted_words() {
    let repo = SearchRepo::new();
    repo.write("a.rs", "// transport retry\nfn diagnostic() {}\n");
    repo.track_all();
    let run = repo.search(&["transport retry jitter", "--def", "--tokens", "500"]);
    assert!(
        run.stdout.contains("\nfn diagnostic() {}\n"),
        "{}",
        run.stdout
    );
}

#[test]
fn corrected_body_tiers_skip_a_comment_body_above_the_line_limit() {
    let repo = SearchRepo::new();
    repo.write("a.rs", format!("// transport retry jitter\nfn diagnostic() {{\n{}}}\n\n// transport retry\nfn counter() {{}}\n", "    // filler\n".repeat(205)));
    repo.track_all();
    let run = repo.search(&["transport retry jitter", "--def", "--tokens", "500"]);
    assert!(run.stdout.contains("\nfn counter() {}\n"), "{}", run.stdout);
    assert!(
        run.stderr.contains("a.rs:2-208 diagnostic"),
        "{}",
        run.stderr
    );
}

#[test]
fn corrected_body_tiers_only_print_a_whole_name_for_one_word() {
    let repo = SearchRepo::new();
    repo.write(
        "a.rs",
        "// transport\nfn helper() {}\nfn transport_retry() {}\nfn transport() {}\n",
    );
    repo.track_all();
    let bare = repo.search(&["transport", "--def", "--tokens", "300"]);
    assert!(
        bare.stdout.contains("\nfn transport() {}\n"),
        "{}",
        bare.stdout
    );
    assert!(
        !bare.stdout.contains("\nfn helper() {}\n")
            && !bare.stdout.contains("\nfn transport_retry() {}\n")
    );
    let repeated = repo.search(&["transport Transport", "--def", "--tokens", "300"]);
    assert!(
        repeated.stdout.contains("a.rs  transport=3"),
        "{}",
        repeated.stdout
    );
    assert!(!repeated.stdout.contains("\nfn transport() {}\n"));
}

#[test]
fn default_word_pages_start_with_the_exact_view() {
    let repo = SearchRepo::new();
    repo.write("a.txt", "the Cache Buffer\n");
    repo.write("b.txt", "the\n");
    let zero_counted = ["b.txt"];
    let rows = |args: &[&str]| {
        let run = repo.search(args);
        json_of(&run)["files"].as_array().unwrap().clone()
    };
    let check =
        |phrase: &str, excluded: &[&str]| {
            let exact = rows(&[phrase, "-S", "--json", "--limit", "40"]);
            let expected: Vec<_> = exact
                .iter()
                .filter_map(|row| {
                    let path = row["path"].as_str().unwrap();
                    (!excluded.contains(&path)).then_some(path)
                })
                .collect();
            assert!(!expected.is_empty());
            let actual = rows(&[phrase, "--json", "--limit", "40"]);
            let paths: Vec<_> = actual
                .iter()
                .map(|row| row["path"].as_str().unwrap())
                .collect();
            assert!(
                paths.starts_with(&expected),
                "{phrase}: {paths:?} does not start with {expected:?}"
            );
            assert!(paths.iter().all(|path| !excluded.contains(path)));
            let page_size = 3;
            let pages: Vec<_> = (0..actual.len())
                .step_by(page_size)
                .flat_map(|offset| {
                    rows(&[
                        phrase,
                        "--json",
                        "--limit",
                        "3",
                        "--offset",
                        &offset.to_string(),
                    ])
                })
                .collect();
            assert_eq!(pages, actual);
            assert!(actual.windows(2).all(
                |rows| rows[0]["score"].as_f64().unwrap() >= rows[1]["score"].as_f64().unwrap()
            ));
        };
    repo.track_all();
    check("the Cache Buffer", &zero_counted);
    repo.write("c.txt", "Cache Buffer\n");
    repo.write("partial.txt", "Cache\n");
    for index in 0..3 {
        repo.write(&format!("new{index}.txt"), "cache buffer\n");
    }
    repo.track_all();
    check("Cache Buffer", &[]);
    check("the Cache Buffer", &zero_counted);
    repo.write("d.txt", "Cache Buffer\n");
    repo.track_all();
    check("Cache Buffer", &[]);
}

#[test]
fn a_file_with_only_an_ignored_word_gives_no_match() {
    let repo = SearchRepo::new();
    repo.write("b.txt", "the\n");
    repo.track_all();
    assert_eq!(repo.search(&["-S", "the Cache Buffer"]).code, 0);
    let run = repo.search(&["the Cache Buffer", "--json"]);
    assert_eq!(run.code, 1);
    let result = json_of(&run);
    assert_eq!(result["total_files"], 0);
    assert_eq!(result["total_lines"], 0);
    assert_eq!(result["ignored_words"], serde_json::json!(["the"]));
    let run = repo.search(&["the Cache Buffer"]);
    assert_eq!(run.code, 1);
    assert!(
        run.stderr.contains("left out; ignored: the)"),
        "{}",
        run.stderr
    );
}

#[test]
fn a_word_list_names_the_ignored_words_in_its_header_and_json() {
    let repo = SearchRepo::new();
    for path in ["a.rs", "b.rs", "c.rs"] {
        repo.write(path, "// cache buffer\n");
    }
    repo.track_all();
    let typed = "The cache of the BUFFER";
    let run = repo.search(&[typed]);
    assert_eq!(run.code, 0);
    assert!(
        run.stdout
            .contains("files: 3 hold all 2 words (ignored: The, of); 3 listed\n"),
        "{}",
        run.stdout
    );
    let result = json_of(&repo.search(&[typed, "--json"]));
    assert_eq!(result["words"], serde_json::json!(["cache", "BUFFER"]));
    assert_eq!(result["ignored_words"], serde_json::json!(["The", "of"]));
    assert_eq!(result["case"], "insensitive");
    assert_eq!(result["files_with_all_words"], 3);
    assert_eq!(result["files"][0]["words_total"], 2);
}

#[test]
fn a_stronger_new_rival_does_not_change_a_body_that_just_fits_its_budget() {
    let repo = SearchRepo::new();
    // `fetch_all` has one more word than `fetch_data`, but only with its body.
    repo.write(
        "a.rs",
        "fn fetch_data() { let amber = 1; }\n\n\
         fn fetch_all() {\n    let data = 1;\n    let lock = 2;\n}\n",
    );
    let query = ["fetch data lock", "--def", "--tokens"];
    let wide = repo.search(&[query[0], query[1], query[2], "5000"]);
    let limit = budget_tokens(&wide.stdout).to_string();
    let run = repo.search(&[query[0], query[1], query[2], &limit]);
    assert_eq!(run.code, 0);
    assert_eq!(
        run.stdout,
        "def a.rs:1-1:\nfn fetch_data() { let amber = 1; }\n\
         3 matching lines not shown; use the same search without --def\n\
         total: 4 lines in 1 file holds a word; 1 files searched, 0 left out\n"
    );
    assert_eq!(run.stdout, wide.stdout);
}

#[test]
fn a_word_query_adds_one_definition_whose_second_word_is_in_its_body() {
    let repo = SearchRepo::new();
    repo.write(
        "a.rs",
        "// fetch data lock\nfn fetch_data() {}\nfn fetch_all() {\n    let data = 1;\n}\n",
    );
    repo.track_all();

    let run = repo.search(&["fetch data lock"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.stdout.contains(
            "\ndef a.rs:2-2: fetch_data, doc: lock\n\
             def a.rs:3-5: fetch_all\n\
             a.rs:2: [fetch_data] fn fetch_data() {}\n"
        ),
        "{}",
        run.stdout
    );
    let value = json_of(&repo.search(&["fetch data lock", "--json"]));
    assert_eq!(value["files"].as_array().unwrap().len(), 1);
    assert_eq!(
        value["files"][0]["added_definition"],
        serde_json::json!({"name":"fetch_all", "line":3, "first_line":3, "end_line":5})
    );
    // A body search has the word rule without an added place.
    let body = repo.search(&["fetch data lock", "--def", "--tokens", "5000"]);
    assert_eq!(body.code, 0, "{}", body.stderr);
    assert!(body.stdout.contains("def a.rs:2-2:"), "{}", body.stdout);
    assert!(!body.stdout.contains("a.rs:3-5"), "{}", body.stdout);
}

#[test]
fn a_word_query_shows_an_extra_definition_beside_two_places_and_no_fourth() {
    let repo = SearchRepo::new();
    let rival = "fn fetch_all() {\n    let data = 1;\n    let lock = 2;\n}\n";
    // Two more definitions hold two words, only in their bodies.
    let others = "fn run() {\n    data(lock);\n}\nfn walk() {\n    data(lock);\n}\n";
    // `fetch_data_lock` has the most words in its name. With its comment,
    // `fetch` has the most words. So `two.rs` has two winners.
    repo.write(
        "two.rs",
        format!("fn fetch_data_lock() {{}}\n// data lock cache\nfn fetch() {{}}\n{rival}{others}"),
    );
    // `one.rs` has one winner, so its second place is the added one.
    repo.write(
        "one.rs",
        format!("fn fetch_data_lock() {{}}\n{rival}{others}// data cache\n"),
    );
    repo.track_all();
    let query = "fetch data lock cache";

    let value = json_of(&repo.search(&[query, "--json"]));
    let files = value["files"].as_array().unwrap();
    let file = |path: &str| files.iter().find(|file| file["path"] == path).unwrap();
    let two = file("two.rs");
    assert_eq!(two["definition"]["name"], "fetch");
    assert_eq!(two["name_match"]["name"], "fetch_data_lock");
    assert!(two.get("added_definition").is_none(), "{two}");
    assert_eq!(two["extra_definition"]["name"], "fetch_all");
    let one = file("one.rs");
    assert_eq!(one["definition"]["name"], "fetch_data_lock");
    assert!(one.get("name_match").is_none(), "{one}");
    assert_eq!(one["added_definition"]["name"], "fetch_all");
    assert_eq!(one["extra_definition"]["name"], "run");

    let run = repo.search(&[query]);
    for line in [
        "def two.rs:4-7: fetch_all",
        "def one.rs:2-5: fetch_all",
        "def one.rs:6-8: run",
    ] {
        assert!(run.lines().contains(&line), "{line}: {}", run.stdout);
    }
    for path in ["one.rs", "two.rs"] {
        let prefix = format!("def {path}:");
        let places = run
            .lines()
            .iter()
            .filter(|l| l.starts_with(&prefix))
            .count();
        assert!(places <= 3, "{path}: {}", run.stdout);
    }
    for unshown in ["def two.rs:8-10", "def two.rs:11-13", "def one.rs:9-11"] {
        assert!(!run.stdout.contains(unshown), "{unshown}: {}", run.stdout);
    }
}

#[test]
fn a_word_query_shows_a_definition_with_two_words_in_its_body_as_the_extra_place() {
    let repo = SearchRepo::new();
    repo.write(
        "a.rs",
        "// fetch data lock\nfn fetch_data() {}\nfn run() {\n    fetch(data);\n}\n",
    );
    repo.track_all();

    let run = repo.search(&["fetch data lock"]);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(
        run.stdout.contains(
            "\ndef a.rs:2-2: fetch_data, doc: lock\n\
             def a.rs:3-5: run\n\
             a.rs:2: [fetch_data] fn fetch_data() {}\n"
        ),
        "{}",
        run.stdout
    );
    let value = json_of(&repo.search(&["fetch data lock", "--json"]));
    let file = &value["files"][0];
    assert_eq!(
        file["extra_definition"],
        serde_json::json!({"name":"run", "line":3, "first_line":3, "end_line":5})
    );
    assert!(file.get("added_definition").is_none(), "{file}");
}

#[test]
fn only_a_counted_list_of_words_has_the_extra_place() {
    let repo = SearchRepo::new();
    repo.write(
        "a.rs",
        "// fetch data lock\nfn fetch_data() {}\nfn run() {\n    fetch(data);\n}\n",
    );
    repo.track_all();
    let counted = json_of(&repo.search(&["fetch data lock", "--json"]));
    assert_eq!(counted["files"][0]["extra_definition"]["name"], "run");

    let others: [&[&str]; 7] = [
        &["fetch data lock", "-i"],
        &["fetch data lock", "-S"],
        &["fetch data lock", "-w"],
        &["fetch data", "-F"],
        &["fetch.data", "-E"],
        &["fetch"],
        &["run", "--def"],
    ];
    for args in others {
        let run = repo.search(&[args, &["--json"]].concat());
        assert!(run.code <= 1, "{args:?}: {}", run.stderr);
        assert!(
            !run.stdout.contains("extra_definition"),
            "{args:?}: {}",
            run.stdout
        );
    }
    // A list of words has `--def` only with `--tokens`, which has no JSON.
    let body = repo.search(&["fetch data lock", "--def", "--tokens", "5000"]);
    assert_eq!(body.code, 0, "{}", body.stderr);
    assert!(body.stdout.contains("def a.rs:2-2:"), "{}", body.stdout);
    assert!(!body.stdout.contains("a.rs:3-5"), "{}", body.stdout);
}

#[test]
fn python_places_read_the_body_of_a_function() {
    let repo = SearchRepo::new();
    repo.write(
        "a.py",
        "# fetch data lock\ndef fetch_data():\n    pass\n\n\
         def run():\n    fetch(data)\n\n\
         def fetch_all():\n    data = 1\n",
    );
    repo.track_all();
    let value = json_of(&repo.search(&["fetch data lock", "--json"]));
    let file = &value["files"][0];
    assert_eq!(file["added_definition"]["name"], "fetch_all", "{file}");
    assert_eq!(file["extra_definition"]["name"], "run", "{file}");
}

#[test]
fn the_mixed_list_weighs_a_word_by_all_searched_files() {
    let repo = SearchRepo::new();
    for name in ["f0.rs", "f1.rs", "f2.rs"] {
        repo.write(name, "// fetch\n");
    }
    repo.write("many.rs", "// fetch\n// fetch\n// fetch\n");
    repo.write("rare.rs", "// data\n");
    for index in 1..=7 {
        repo.write(&format!("n{index}.txt"), "none\n");
    }
    repo.track_all();
    let order = |args: &[&str]| {
        let value = json_of(&repo.search(&[&["fetch data", "--json"], args].concat()));
        let files = value["files"].as_array().unwrap();
        let paths = files.iter().map(|f| f["path"].as_str().unwrap().to_owned());
        paths.collect::<Vec<_>>()
    };
    // The files without a match change the weight of each word.
    assert_eq!(
        order(&[]),
        ["many.rs", "f0.rs", "rare.rs", "f1.rs", "f2.rs"]
    );
    assert_eq!(
        order(&["-t", "rust"]),
        ["many.rs", "rare.rs", "f0.rs", "f1.rs", "f2.rs"]
    );
}

#[test]
fn a_token_budget_holds_a_file_block_with_its_extra_place() {
    let repo = SearchRepo::new();
    let source = "// fetch data lock\nfn fetch_data() {}\nfn run() {\n    fetch(data);\n}\n";
    repo.write("a.rs", source);
    repo.write("b.rs", source);
    repo.track_all();
    let whole = repo.search(&["fetch data lock"]);
    assert!(
        whole.lines().contains(&"def b.rs:3-5: run"),
        "{}",
        whole.stdout
    );

    let limit = budget_tokens(&whole.stdout) - 1;
    let run = repo.search(&["fetch data lock", "--tokens", &limit.to_string()]);

    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(budget_tokens(&run.stdout) <= limit, "{}", run.stdout);
    assert!(run.lines().contains(&"def a.rs:3-5: run"), "{}", run.stdout);
    assert!(!run.stdout.contains("def b.rs:"), "{}", run.stdout);
    // The counts of the cut view stay true: one file, and two of four lines.
    assert!(
        run.stdout
            .contains("files: 2 hold all 3 words, 0 hold some; 1 listed\n"),
        "{}",
        run.stdout
    );
    assert!(
        run.stdout.contains("match lines elided beyond 2 of 4"),
        "{}",
        run.stdout
    );
}

#[test]
fn the_pages_of_a_mixed_word_list_join_to_the_whole_list() {
    let repo = SearchRepo::new();
    // Today's list holds the files with all the words, here inside other words.
    // The new order brings the files that hold two of them at their start.
    for i in 0..6 {
        repo.write(&format!("src/full{i}.rs"), "// xfetch xdata xlock\n");
    }
    for i in 0..5 {
        repo.write(&format!("src/part{i}.rs"), "// fetch data\n");
    }
    repo.track_all();
    let page = |limit: usize, offset: usize| {
        let (limit, offset) = (limit.to_string(), offset.to_string());
        let args = [
            "fetch data lock",
            "--limit",
            &limit,
            "--offset",
            &offset,
            "--json",
        ];
        let run = repo.search(&args);
        assert_eq!(run.code, 0, "{}", run.stderr);
        json_of(&run)
    };
    let files = |answer: &Value| -> Vec<(String, f64)> {
        answer["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| {
                (
                    file["path"].as_str().unwrap().to_owned(),
                    file["score"].as_f64().unwrap(),
                )
            })
            .collect()
    };

    let whole = files(&page(20, 0));
    let expected: Vec<(String, f64)> = (0..11)
        .map(|at| {
            let kind = if at % 2 == 0 { "full" } else { "part" };
            (format!("src/{kind}{}.rs", at / 2), f64::from(11 - at))
        })
        .collect();
    assert_eq!(whole, expected);
    for limit in [3, 7, 20] {
        let joined: Vec<(String, f64)> = (0..whole.len())
            .step_by(limit)
            .flat_map(|offset| files(&page(limit, offset)))
            .collect();
        assert_eq!(joined, whole, "--limit {limit}");
    }
}

#[test]
fn the_second_list_adds_a_file_only_with_two_of_the_words() {
    let repo = SearchRepo::new();
    for name in ["a.rs", "b.rs", "c.rs"] {
        repo.write(name, "// fetch data lock\n");
    }
    repo.write("one.rs", "// lock\n".repeat(50));
    // A hit inside a longer word counts for the two words.
    repo.write("two.rs", "// data xlock\n");
    repo.track_all();
    let paths = |query: &str| {
        let value = json_of(&repo.search(&[query, "--json"]));
        assert_eq!(
            value["total_files"],
            value["files"].as_array().unwrap().len()
        );
        let files = value["files"].as_array().unwrap().clone();
        let mut paths: Vec<_> = files
            .iter()
            .map(|f| f["path"].as_str().unwrap().to_owned())
            .collect();
        paths.sort_unstable();
        paths
    };
    // Three files hold all the words, so only the second list adds a file.
    assert_eq!(paths("fetch data lock"), ["a.rs", "b.rs", "c.rs", "two.rs"]);
    // Two files hold all the words. The first list then holds each file.
    repo.write("c.rs", "// fetch\n");
    assert_eq!(
        paths("fetch data lock"),
        ["a.rs", "b.rs", "c.rs", "one.rs", "two.rs"]
    );
}

#[test]
fn a_mixed_page_counts_the_full_files_after_it_as_the_larger_limit_lists_them() {
    let repo = SearchRepo::new();
    // The full files hold the words inside other words only, so the new order
    // brings the partial files between them.
    for i in 0..4 {
        repo.write(&format!("src/full{i}.rs"), "// xfetch xdata xlock\n");
    }
    for i in 0..8 {
        repo.write(&format!("src/part{i}.rs"), "// fetch data\n");
    }
    repo.track_all();
    let search = |args: &[&str]| {
        let run = repo.search(&[&["fetch data lock"], args].concat());
        assert_eq!(run.code, 0, "{}", run.stderr);
        run
    };
    let not_listed = |run: &Run| -> Vec<String> {
        run.lines()
            .into_iter()
            .filter(|line| line.starts_with("not listed: "))
            .map(str::to_owned)
            .collect()
    };

    // Each expected number comes from the whole answer, not from a page.
    let whole = json_of(&search(&["--limit", "40", "--json"]));
    let files: Vec<(&str, bool)> = whole["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| {
            (
                file["path"].as_str().unwrap(),
                file["words_matched"] == file["words_total"],
            )
        })
        .collect();
    assert_eq!(whole["total_files"], files.len());
    let full: Vec<&str> = files.iter().filter(|f| f.1).map(|f| f.0).collect();
    assert_eq!(whole["files_with_all_words"], full.len());
    let heading = format!("files: {} hold all 3 words", full.len());

    let (on_page, after) = files.split_at(3);
    let full_after = after.iter().filter(|f| f.1).count();
    let other_after = after.len() - full_after;
    assert!(
        on_page.iter().any(|f| f.1) && on_page.iter().any(|f| !f.1),
        "the page has both kinds: {files:?}"
    );
    assert!(
        full_after > 1 && other_after > 1,
        "both kinds stand after the page: {files:?}"
    );
    let reach = files.iter().rposition(|f| f.1).unwrap() + 1;
    let page = search(&["--limit", "3"]);
    assert!(
        page.lines().iter().any(|line| line.starts_with(&heading)),
        "{}",
        page.stdout
    );
    assert_eq!(
        not_listed(&page),
        [
            format!(
                "not listed: {full_after} more files hold all 3 words (--limit {reach} lists them)"
            ),
            format!(
                "not listed: {other_after} more files hold some of the words (--limit N lists more)"
            ),
        ],
        "{}",
        page.stdout
    );

    // The stated limit lists each full file. Only partial files stand after it.
    let larger = search(&["--limit", &reach.to_string()]);
    let listed = word_headers(&larger.stdout);
    assert!(
        full.iter().all(|path| listed.iter().any(|p| p == path)),
        "{}",
        larger.stdout
    );
    let rest = files.len() - reach;
    assert!(rest > 1, "partial files stand after it: {files:?}");
    assert_eq!(
        not_listed(&larger),
        [format!(
            "not listed: {rest} more files hold some of the words (--limit N lists more)"
        )],
        "{}",
        larger.stdout
    );
}

/// 16 files hold all three words inside other words. The new order brings files
/// with two of the words between them.
fn sixteen_full_files() -> SearchRepo {
    let repo = SearchRepo::new();
    for i in 0..16 {
        repo.write(&format!("src/full{i:02}.rs"), "// xfetch xdata xlock\n");
    }
    for i in 0..8 {
        repo.write(&format!("src/part{i}.rs"), "// fetch data\n");
    }
    repo.track_all();
    repo
}

/// The files with all three words that a text answer lists, and the number that
/// its `not listed:` line gives for the others.
fn full_files_accounted(stdout: &str) -> (usize, usize) {
    let listed = stdout
        .lines()
        .filter(|line| line.contains("  fetch=1 data=1 lock=1"))
        .count();
    let lines: Vec<&str> = stdout
        .lines()
        .filter(|line| line.starts_with("not listed: ") && line.contains(" all 3 words"))
        .collect();
    assert!(lines.len() <= 1, "{stdout}");
    let not_listed = lines.first().map_or(0, |line| {
        let count = line["not listed: ".len()..].split(' ').next().unwrap();
        count.parse().unwrap()
    });
    (listed, not_listed)
}

#[test]
fn a_token_cut_counts_every_full_file_that_it_does_not_list() {
    let repo = sixteen_full_files();
    let mut seen = Vec::new();
    for tokens in (100..400).step_by(10) {
        let run = repo.search(&["fetch data lock", "--tokens", &tokens.to_string()]);
        assert_eq!(run.code, 0, "{}", run.stderr);
        if full_files_accounted(&run.stdout).0 == 2 {
            seen.push(run.stdout);
        }
    }
    assert!(!seen.is_empty(), "no token limit lists two full files");
    for stdout in seen {
        assert!(stdout.contains("files: 16 hold all 3 words; "), "{stdout}");
        assert!(
            stdout.contains("\nnot listed: 14 more files hold all 3 words ("),
            "{stdout}"
        );
    }
}

#[test]
fn listed_and_not_listed_full_files_are_all_the_full_files_under_each_limit() {
    let repo = sixteen_full_files();
    let (mut token_cuts, mut page_cuts, mut both_cuts) = (0, 0, 0);
    for limit in [None, Some("3"), Some("40")] {
        for tokens in [None, Some(150), Some(200), Some(300), Some(450), Some(5000)] {
            let tokens = tokens.map(|n: usize| n.to_string());
            let mut args = vec!["fetch data lock"];
            args.extend(limit.iter().flat_map(|n| ["--limit", n]));
            args.extend(tokens.iter().flat_map(|n| ["--tokens", n.as_str()]));
            let run = repo.search(&args);
            assert_eq!(run.code, 0, "{}", run.stderr);
            let (listed, not_listed) = full_files_accounted(&run.stdout);
            assert!(listed > 0, "{args:?}\n{}", run.stdout);
            assert_eq!(listed + not_listed, 16, "{args:?}\n{}", run.stdout);
            // The marker also names `--tokens`, so read only the line of the count.
            let lines = run.lines();
            let note = lines
                .iter()
                .find(|l| l.starts_with("not listed: ") && l.contains(" all 3 words"));
            let by_tokens = note.is_some_and(|l| l.contains("a larger --tokens N"));
            let by_page = note.is_some_and(|l| l.contains("--limit "));
            match (by_tokens, by_page) {
                (true, true) => both_cuts += 1,
                (true, false) => token_cuts += 1,
                (false, true) => page_cuts += 1,
                (false, false) => assert_eq!(listed, 16, "{args:?}\n{}", run.stdout),
            }
        }
    }
    assert!(
        token_cuts > 0 && page_cuts > 0 && both_cuts > 0,
        "{token_cuts} {page_cuts} {both_cuts}"
    );

    // The other forms take no token limit. JSON pages; `-l` lists every full file.
    for limit in ["3", "10", "40"] {
        let json = json_of(&repo.search(&["fetch data lock", "--json", "--limit", limit]));
        let listed = json["files"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|file| file["words_matched"] == 3)
            .count();
        let not_listed = json["notices"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|note| note.as_str()?.strip_prefix("not listed: "))
            .find(|note| note.contains(" all 3 words"))
            .map_or(0, |note| note.split(' ').next().unwrap().parse().unwrap());
        assert_eq!(listed + not_listed, 16_usize, "--limit {limit}: {json}");
    }
    let paths = repo.search(&["fetch data lock", "-l"]);
    assert_eq!(paths.lines().len(), 16, "{}", paths.stdout);
    assert!(
        paths
            .stderr
            .contains("total: 16 files hold all 3 words; not listed: 8 files hold only some "),
        "{}",
        paths.stderr
    );
}

#[test]
fn a_case_or_whole_word_flag_gives_a_word_list_no_new_order() {
    let repo = SearchRepo::new();
    // Three files hold all the words inside other words. The others hold two
    // at their start, the vendored file and the translation file most often.
    for i in 0..3 {
        repo.write(&format!("src/full{i}.rs"), "// xfetch xdata xlock\n");
    }
    for i in 0..2 {
        repo.write(&format!("src/part{i}.rs"), "// fetch data\n");
    }
    repo.write("vendor/dep.rs", "// fetch data\n".repeat(5));
    repo.write("i18n/de.po", "msgid \"fetch data\"\n".repeat(4));
    repo.track_all();
    let paths = |flags: &[&str]| -> Vec<String> {
        let run = repo.search(&[&["fetch data lock", "--json"], flags].concat());
        assert_eq!(run.code, 0, "{}", run.stderr);
        json_of(&run)["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["path"].as_str().unwrap().to_owned())
            .collect()
    };

    assert_eq!(
        paths(&[]),
        [
            "src/full0.rs",
            "src/part0.rs",
            "src/full1.rs",
            "src/part1.rs",
            "src/full2.rs",
            "vendor/dep.rs",
            "i18n/de.po",
        ]
    );
    for flag in ["-i", "-S"] {
        assert_eq!(
            paths(&[flag]),
            ["src/full0.rs", "src/full1.rs", "src/full2.rs"],
            "{flag}"
        );
    }
    // No file holds all three whole words. The list of today puts more hits first.
    assert_eq!(
        paths(&["-w"]),
        [
            "vendor/dep.rs",
            "i18n/de.po",
            "src/part0.rs",
            "src/part1.rs"
        ]
    );
}
