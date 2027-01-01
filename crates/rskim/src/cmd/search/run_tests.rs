//! Tests of the query set-up in `mod.rs`: the root rule, the query compile and
//! the output form.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};

use super::args::{ListMode, QueryFlags, SearchAction, parse_flags};
use super::gitdir::{RootRules, SEARCH_ROOT_WORDS, resolve_scan_root};
use super::render::{Format, MatchMode};
use super::scan::QueryPlan;
use super::{build_query, format_of};

fn flags(args: &[&str]) -> QueryFlags {
    let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
    match parse_flags(&args).unwrap() {
        SearchAction::Query(flags) => *flags,
        other => panic!("expected a query, got {other:?}"),
    }
}

/// A canonical temporary folder; the walk of a test stops there.
fn sandbox() -> (tempfile::TempDir, PathBuf, RootRules) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().canonicalize().unwrap();
    let rules = RootRules {
        ceilings: vec![path.clone()],
        ..RootRules::default()
    };
    (dir, path, rules)
}

// ============================================================================
// resolve_scan_root
// ============================================================================

#[test]
fn an_explicit_root_is_canonical_and_gives_no_notice() {
    let (_dir, path, rules) = sandbox();
    std::fs::create_dir(path.join("proj")).unwrap();
    let root = resolve_scan_root(
        Some(&path.join("proj/../proj")),
        &path,
        &rules,
        &SEARCH_ROOT_WORDS,
    )
    .unwrap();
    assert_eq!(root.path, path.join("proj"));
    assert_eq!(root.notice, None);
}

#[test]
fn an_explicit_root_must_exist_and_be_a_folder() {
    let (_dir, path, rules) = sandbox();
    let missing = resolve_scan_root(
        Some(&path.join("missing")),
        &path,
        &rules,
        &SEARCH_ROOT_WORDS,
    )
    .unwrap_err();
    assert!(missing.message().starts_with("--root "), "{missing}");

    std::fs::write(path.join("file.txt"), "x").unwrap();
    let file = resolve_scan_root(
        Some(&path.join("file.txt")),
        &path,
        &rules,
        &SEARCH_ROOT_WORDS,
    )
    .unwrap_err();
    assert!(file.message().ends_with("is not a directory"), "{file}");
}

#[test]
fn an_implicit_search_from_the_filesystem_root_is_refused() {
    let err = resolve_scan_root(
        None,
        Path::new("/"),
        &RootRules::default(),
        &SEARCH_ROOT_WORDS,
    )
    .unwrap_err();
    assert_eq!(
        err.message(),
        "refusing to search / implicitly; pass --root /"
    );
    // `--root /` is the way to ask for it.
    let ok = resolve_scan_root(
        Some(Path::new("/")),
        Path::new("/"),
        &RootRules::default(),
        &SEARCH_ROOT_WORDS,
    );
    assert_eq!(ok.unwrap().path, Path::new("/"));
}

#[test]
fn an_implicit_root_is_the_repository_and_the_notice_names_it() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().canonicalize().unwrap().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("src/deep")).unwrap();
    let rules = RootRules::default();

    let below =
        resolve_scan_root(None, &repo.join("src/deep"), &rules, &SEARCH_ROOT_WORDS).unwrap();
    assert_eq!(below.path, repo);
    assert_eq!(
        below.notice.as_deref(),
        Some(format!("searching {repo:?} (the repository that holds the current folder)").as_str())
    );

    let at_root = resolve_scan_root(None, &repo, &rules, &SEARCH_ROOT_WORDS).unwrap();
    assert_eq!(at_root.path, repo);
    assert_eq!(at_root.notice, None);
}

#[test]
fn a_ceiling_overflow_searches_the_working_folder_and_the_notice_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().canonicalize().unwrap().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("src")).unwrap();
    let rules = RootRules {
        ceilings_dropped: 3,
        ..RootRules::default()
    };

    let root = resolve_scan_root(None, &repo.join("src"), &rules, &SEARCH_ROOT_WORDS).unwrap();

    assert_eq!(root.path, repo.join("src"));
    assert_eq!(
        root.notice.unwrap(),
        format!(
            "GIT_CEILING_DIRECTORIES has 67 entries; the search reads the first 64 and drops 3. \
             It does not go above {:?} to find a repository, \
             so the tracked files that the walk skips (hidden and ignored files) are not searched",
            repo.join("src")
        )
    );
}

#[test]
fn a_ceiling_overflow_gives_the_same_notice_to_an_explicit_root() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().canonicalize().unwrap().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("src")).unwrap();
    let rules = RootRules {
        ceilings_dropped: 1,
        ..RootRules::default()
    };

    let root =
        resolve_scan_root(Some(&repo.join("src")), &repo, &rules, &SEARCH_ROOT_WORDS).unwrap();

    assert_eq!(root.path, repo.join("src"));
    let notice = root.notice.unwrap();
    assert!(
        notice.starts_with(
            "GIT_CEILING_DIRECTORIES has 65 entries; the search reads the first 64 and drops 1."
        ),
        "{notice}"
    );
}

#[test]
fn a_ceiling_overflow_gives_no_notice_to_a_root_that_holds_a_repository() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().canonicalize().unwrap().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    let rules = RootRules {
        ceilings_dropped: 1,
        ..RootRules::default()
    };

    // The walk had no reason to go up, so the dropped entries changed nothing.
    assert_eq!(
        resolve_scan_root(Some(&repo), &repo, &rules, &SEARCH_ROOT_WORDS)
            .unwrap()
            .notice,
        None
    );
    assert_eq!(
        resolve_scan_root(None, &repo, &rules, &SEARCH_ROOT_WORDS)
            .unwrap()
            .notice,
        None
    );
}

#[test]
fn a_repository_that_another_user_owns_is_not_the_implicit_root_and_the_notice_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().canonicalize().unwrap().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("src/deep")).unwrap();
    let rules = RootRules {
        owns: |_| false,
        ..RootRules::default()
    };

    let root = resolve_scan_root(None, &repo.join("src/deep"), &rules, &SEARCH_ROOT_WORDS).unwrap();

    assert_eq!(root.path, repo.join("src/deep"));
    assert_eq!(
        root.notice.unwrap(),
        format!(
            "the .git entry in {repo:?} belongs to another user; \
             the search does not go above {:?} to find a repository",
            repo.join("src/deep")
        )
    );
}

#[test]
fn a_repository_that_another_user_owns_gives_the_same_notice_to_an_explicit_root() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().canonicalize().unwrap().join("repo");
    std::fs::create_dir_all(repo.join(".git")).unwrap();
    std::fs::create_dir_all(repo.join("src")).unwrap();
    let rules = RootRules {
        owns: |_| false,
        ..RootRules::default()
    };

    let root =
        resolve_scan_root(Some(&repo.join("src")), &repo, &rules, &SEARCH_ROOT_WORDS).unwrap();

    assert_eq!(root.path, repo.join("src"));
    assert!(root.notice.unwrap().contains("belongs to another user"),);
}

#[test]
fn an_implicit_root_outside_a_repository_is_the_working_folder() {
    let (_dir, path, rules) = sandbox();
    std::fs::create_dir_all(path.join("a/b")).unwrap();
    let root = resolve_scan_root(None, &path.join("a/b"), &rules, &SEARCH_ROOT_WORDS).unwrap();
    assert_eq!(root.path, path.join("a/b"));
    assert_eq!(root.notice, None);
}

// ============================================================================
// build_query
// ============================================================================

#[test]
fn a_pattern_gets_the_match_mode_of_its_flags() {
    let cases = [
        (&["needle"][..], MatchMode::Literal),
        (&["-w", "needle"][..], MatchMode::Word),
        (&["-E", "needle"][..], MatchMode::Regex),
        (&["-E", "-w", "needle"][..], MatchMode::Regex),
    ];
    for (args, mode) in cases {
        let (query, info) = build_query(&flags(args)).unwrap();
        assert_eq!(info.mode, mode, "{args:?}");
        assert_eq!(info.text, "needle");
        assert!(info.words.is_empty());
        assert!(matches!(query.plan, QueryPlan::Pattern(_)));
    }
}

#[test]
fn the_identifier_flag_follows_the_shape_of_the_pattern() {
    let (bare, _) = build_query(&flags(&["needle"])).unwrap();
    assert!(bare.identifier);
    let (regex, _) = build_query(&flags(&["-E", "needle"])).unwrap();
    assert!(!regex.identifier);
    let (dotted, _) = build_query(&flags(&["a.b"])).unwrap();
    assert!(!dotted.identifier);
}

#[test]
fn case_flags_decide_the_case_of_a_pattern() {
    let ignore = |args: &[&str]| build_query(&flags(args)).unwrap().1.ignore_case;
    assert!(!ignore(&["Needle"]));
    assert!(ignore(&["-i", "Needle"]));
    assert!(ignore(&["-S", "needle"]));
    assert!(!ignore(&["-S", "Needle"]));
    assert!(ignore(&["-i", "-S", "Needle"]), "-i wins over -S");
}

#[test]
fn a_word_query_has_one_case_rule_for_the_whole_phrase() {
    let (query, info) = build_query(&flags(&["-S", "alpha Beta"])).unwrap();
    assert_eq!(info.mode, MatchMode::Words);
    assert_eq!(info.words, ["alpha", "Beta"]);
    assert_eq!(info.text, "alpha Beta");
    assert!(!info.ignore_case, "one capital makes the phrase sensitive");
    match query.plan {
        QueryPlan::Words(matchers) => assert_eq!(matchers.len(), 2),
        _ => panic!("expected the legacy word plan"),
    }
    assert!(!query.identifier);

    let (_, lower) = build_query(&flags(&["-S", "alpha beta"])).unwrap();
    assert!(lower.ignore_case);
}

#[test]
fn a_default_word_list_ignores_case_but_one_name_stays_exact() {
    let text = "fn FetchData() {}";
    let (query, _) = build_query(&flags(&["fetch data"])).unwrap();
    let QueryPlan::Counted(words) = query.plan else {
        panic!("expected the counted word plan");
    };
    assert!(words.matchers.iter().all(|matcher| matcher.is_match(text)));

    let (query, _) = build_query(&flags(&["fetchData"])).unwrap();
    let QueryPlan::Pattern(matcher) = query.plan else {
        panic!("expected the pattern plan");
    };
    assert!(!matcher.is_match(text));
}

#[test]
fn explicit_word_rules_keep_the_previous_text() {
    let (_dir, root, _) = sandbox();
    std::fs::write(
        root.join("a.rs"),
        "fn Fetch_data() {}\n// fetch data the\n// prefetch data\n",
    )
    .unwrap();
    for (flag, count) in [("-i", 3), ("-S", 1)] {
        let expected = format!(
            "note: only 1 file holds all 3 words; files with fewer words follow (most words first)\n\
             files: 1 holds all 3 words, 0 hold some; 1 listed\n\
             a.rs  Fetch={count} data=3 the=1\n\
             a.rs:1: [Fetch_data] fn Fetch_data() {{}}\n\
             a.rs:2: [top] // fetch data the\n\
             total: 3 lines in 1 file holds a word; 1 files searched, 0 left out\n"
        );
        let rendered = super::search(
            &flags(&[flag, "Fetch data the"]),
            &root,
            std::time::Instant::now(),
        )
        .unwrap()
        .rendered;
        assert_eq!(rendered.stdout, expected, "{flag}");
        assert!(rendered.stderr.is_empty(), "{flag}");
    }
    for (args, expected) in [
        (
            &["-w", "Fetch data the"][..],
            "note: no file holds all 3 words; files with fewer words follow (most words first)\n\
             files: 0 hold all 3 words, 1 hold some; 1 listed\n\
             a.rs  data=2 the=1\n\
             a.rs:1: fn Fetch_data() {}\n\
             def a.rs:1-1: Fetch_data\n\
             a.rs:2: [top] // fetch data the\n\
             a.rs:3: [top] // prefetch data\n\
             total: 2 lines in 1 file holds a word; 1 files searched, 0 left out\n",
        ),
        (
            &["--def", "--tokens", "500", "Fetch data the"][..],
            "def a.rs:1-1:\nfn Fetch_data() {}\n\
             2 matching lines not shown; use the same search without --def\n\
             total: 3 lines in 1 file holds a word; 1 files searched, 0 left out\n",
        ),
    ] {
        let rendered = super::search(&flags(args), &root, std::time::Instant::now())
            .unwrap()
            .rendered;
        assert_eq!(rendered.stdout, expected, "{args:?}");
        assert!(rendered.stderr.is_empty(), "{args:?}");
    }
}

#[test]
fn an_invalid_pattern_is_a_usage_error_that_quotes_the_pattern() {
    let err = build_query(&flags(&["-E", "("])).err().unwrap();
    assert!(err.message().starts_with("invalid pattern \"(\""), "{err}");
    // A literal bracket is not an error.
    assert!(build_query(&flags(&["("])).is_ok());
}

// ============================================================================
// format_of
// ============================================================================

#[test]
fn the_list_mode_and_the_json_flag_pick_the_output_form() {
    assert_eq!(format_of(&flags(&["x"])), Format::Text);
    assert_eq!(format_of(&flags(&["x", "--json"])), Format::Json);
    assert_eq!(format_of(&flags(&["-l", "x"])), Format::FilesWithMatches);
    assert_eq!(format_of(&flags(&["-c", "x"])), Format::Counts);
    assert_eq!(flags(&["-c", "x"]).list, ListMode::Counts);
}

// ============================================================================
// search: the word view
// ============================================================================

/// A list that repeats one word in two cases counts one word. More than five
/// files hold it, so the files after the fifth are sorted again.
#[test]
fn a_list_that_leaves_one_counted_word_ranks_more_than_five_files() {
    let (_dir, root, _) = sandbox();
    // No file holds a typed case, so each file comes from the counted rule.
    for (name, count) in [
        ("a.rs", 4),
        ("b.rs", 5),
        ("c.rs", 6),
        ("d.rs", 7),
        ("e.rs", 8),
        ("f_test.rs", 1),
        ("g.md", 3),
    ] {
        std::fs::write(root.join(name), "// TIMEOUT\n".repeat(count)).unwrap();
    }

    let outcome = super::search(
        &flags(&["--json", "Timeout timeout"]),
        &root,
        std::time::Instant::now(),
    )
    .unwrap();

    assert!(outcome.matched);
    let json: serde_json::Value = serde_json::from_str(&outcome.rendered.stdout).unwrap();
    assert_eq!(json["words"], serde_json::json!(["Timeout"]));
    assert_eq!(json["ignored_words"], serde_json::json!([]));
    assert_eq!(json["files_with_all_words"], 7);
    let listed: Vec<_> = json["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect();
    // The first five keep the order of file kind, then count. After them the
    // count decides, so the document comes before the test file.
    assert_eq!(
        listed,
        ["e.rs", "d.rs", "c.rs", "b.rs", "a.rs", "g.md", "f_test.rs"]
    );
}

// ============================================================================
// The mixed list
// ============================================================================

/// The JSON answer of a search of `args` in a folder that holds `files`.
fn json_answer(files: &[(&str, &str)], args: &[&str]) -> serde_json::Value {
    let (_dir, root, _) = sandbox();
    for (path, source) in files {
        std::fs::write(root.join(path), source).unwrap();
    }
    let args: Vec<&str> = args.iter().copied().chain(["--json"]).collect();
    let rendered = super::search(&flags(&args), &root, std::time::Instant::now())
        .unwrap()
        .rendered;
    serde_json::from_str(&rendered.stdout).unwrap()
}

fn listed(answer: &serde_json::Value) -> Vec<&str> {
    answer["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| file["path"].as_str().unwrap())
        .collect()
}

#[test]
fn a_list_with_the_flag_i_keeps_its_order_and_gets_no_extra_place_and_no_new_order() {
    let files = [
        (
            "a.rs",
            "// fetch data lock\nfn fetch_data() {}\nfn fetch_all() {\n    let data = 1;\n}\n\
             fn run() {\n    fetch(data);\n}\n",
        ),
        ("b.rs", "// xfetch xdata xlock\n"),
        ("c.rs", "// xfetch xdata xlock\n"),
        ("z.rs", "// fetch data\n// fetch data\n// fetch data\n"),
    ];
    let counted = json_answer(&files, &["fetch data lock"]);
    assert_eq!(listed(&counted), ["a.rs", "b.rs", "z.rs", "c.rs"]);
    assert!(counted["files"][0].get("extra_definition").is_some());

    let plain = json_answer(&files, &["-i", "fetch data lock"]);
    assert_eq!(listed(&plain), ["a.rs", "b.rs", "c.rs"]);
    assert!(plain["files"][0].get("extra_definition").is_none());
}

#[test]
fn a_short_list_keeps_each_file_of_today_and_gets_scores_that_fall_by_one() {
    let rest: Vec<String> = (1..=14).map(|i| format!("w{i:02}")).collect();
    let many = format!("Fetch fetch data {}", rest.join(" "));
    let files = [
        ("full.rs", "// xfetch xdata\n"),
        ("more.rs", "// xfetch xdata\n// xfetch\n"),
        ("part.rs", "// fetch\n"),
        ("inside.rs", "// xfetch\n"),
    ];
    let inside_only = [files[0], files[1], files[3]];
    for (files, query) in [
        // 17 typed words.
        (&files[..], many.as_str()),
        // One counted word: the other typed word is ignored.
        (&files[..], "the fetch"),
        // No hit at the start of a word part.
        (&inside_only[..], "fetch data"),
    ] {
        let answer = json_answer(files, &[query]);
        let mut paths = listed(&answer);
        paths.sort_unstable();
        let mut all: Vec<&str> = files.iter().map(|(path, _)| *path).collect();
        all.sort_unstable();
        assert_eq!(paths, all, "{query}");
        let scores: Vec<f64> = answer["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|file| file["score"].as_f64().unwrap())
            .collect();
        let falling: Vec<f64> = (1..=files.len()).rev().map(|n| n as f64).collect();
        assert_eq!(scores, falling, "{query}");
    }
}
