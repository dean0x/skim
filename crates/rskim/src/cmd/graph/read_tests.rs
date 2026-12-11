use std::{fs, path::Path};

use super::*;
use crate::cmd::graph::build::{self, Limits};
use crate::cmd::graph::{complete, walk};

fn pool() -> rayon::ThreadPool {
    rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .unwrap()
}

#[test]
fn graph_refuses_implicit_filesystem_root_in_its_own_words() {
    let result = GraphSource::open_at(None, Path::new("/"), &RootRules::default(), &pool());
    assert_eq!(
        result.unwrap_err().message(),
        "refusing to read / implicitly for a graph; pass --root /"
    );
}

#[cfg(unix)]
#[test]
fn graph_keeps_subtree_below_foreign_owned_repository() {
    let dir = tempfile::tempdir().unwrap();
    let parent = dir.path().canonicalize().unwrap();
    let repo = parent.join("re\u{1b}po");
    let sub = repo.join("src");
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::create_dir(&sub).unwrap();
    let rules = RootRules::with_owner_check(|_| false);

    let root = resolve_scan_root(None, &sub, &rules, &GRAPH_ROOT_WORDS).unwrap();

    assert_eq!(root.path, sub);
    assert_eq!(
        root.notice.unwrap(),
        format!(
            "the .git entry in \"{0}/re\\033po\" belongs to another user; \
             the graph does not go above \"{0}/re\\033po/src\" to find a repository",
            parent.display()
        )
    );
}

#[test]
fn graph_refuses_an_unreadable_repository() {
    let dir = tempfile::tempdir().unwrap();
    gix::init(dir.path()).unwrap();
    let sub = dir.path().join("sub");
    fs::create_dir(&sub).unwrap();
    fs::remove_file(dir.path().join(".git/HEAD")).unwrap();
    let error = GraphSource::open_at(Some(&sub), &sub, &RootRules::default(), &pool()).unwrap_err();
    assert!(error.message().contains("HEAD"), "{}", error.message());
}

#[test]
fn graph_root_note_and_explicit_subfolder_use_shared_root_rules() {
    let dir = tempfile::tempdir().unwrap();
    gix::init(dir.path()).unwrap();
    let sub = dir.path().join("sub");
    fs::create_dir(&sub).unwrap();
    fs::write(dir.path().join("outer.rs"), "fn outer() {}").unwrap();
    fs::write(sub.join("inner.rs"), "fn inner() {}").unwrap();
    let sub = sub.canonicalize().unwrap();
    let rules = RootRules::default();
    let pool = pool();
    let implicit = GraphSource::open_at(None, &sub, &rules, &pool).unwrap();
    assert!(implicit.notice.unwrap().starts_with("the graph reads "));
    let explicit = GraphSource::open_at(Some(&sub), &sub, &rules, &pool).unwrap();
    assert_eq!(explicit.paths(), [Path::new("inner.rs")]);
    assert!(explicit.notice.is_none());
}

#[test]
fn target_matches_only_the_listed_spelling_without_a_read() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    let file = dir.path().join("src/b.rs");
    fs::write(&file, "fn listed() {}\n").unwrap();
    fs::write(dir.path().join("a.rs"), "fn first() {}\n").unwrap();
    let source =
        GraphSource::open_at(Some(dir.path()), dir.path(), &RootRules::default(), &pool()).unwrap();
    fs::remove_file(file).unwrap();
    fs::write(dir.path().join("src/new.rs"), "fn unlisted() {}\n").unwrap();

    assert_eq!(source.target("src/b.rs"), Ok(1));
    assert_eq!(source.target("./src/b.rs"), Ok(1));
    for alias in [
        "././src/b.rs",
        "src//b.rs",
        "src/./b.rs",
        "src/b.rs/",
        "src/new.rs",
    ] {
        assert_eq!(
            source.target(alias),
            Err(TargetMiss::NotInUniverse),
            "{alias}"
        );
    }
}

#[test]
fn target_distinguishes_non_code_files_from_missing_candidates() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("folder.txt")).unwrap();
    fs::write(dir.path().join("notes.txt"), b"\0").unwrap();
    fs::write(dir.path().join("README"), b"notes").unwrap();
    let source =
        GraphSource::open_at(Some(dir.path()), dir.path(), &RootRules::default(), &pool()).unwrap();

    for path in ["notes.txt", "README"] {
        assert_eq!(source.target(path), Err(TargetMiss::NotCode));
    }
    for path in ["folder.txt", "absent.rs"] {
        assert_eq!(source.target(path), Err(TargetMiss::NotInUniverse));
    }
}

#[test]
fn target_rejects_invalid_paths_before_lookup() {
    let dir = tempfile::tempdir().unwrap();
    let source =
        GraphSource::open_at(Some(dir.path()), dir.path(), &RootRules::default(), &pool()).unwrap();

    for path in [
        "/file.rs",
        ".//file.rs",
        "src/../file.rs",
        "../file.rs",
        "a\0.rs",
        "a\u{0085}.rs",
    ] {
        assert_eq!(
            source.target(path),
            Err(TargetMiss::InvalidPath),
            "{path:?}"
        );
    }
    let at_limit = format!("{}ab.rs", "é".repeat(2045));
    assert_eq!(at_limit.len(), 4095);
    assert_eq!(
        source.target(&format!("{at_limit}x")),
        Err(TargetMiss::NotInUniverse)
    );
    assert_eq!(
        source.target(&format!("{at_limit}\0x")),
        Err(TargetMiss::PathTooLong)
    );
}

#[cfg(unix)]
#[test]
fn only_code_candidates_are_read_and_both_count_identities_hold() {
    let dir = tempfile::tempdir().unwrap();
    let file = |path: &str, text: &str| fs::write(dir.path().join(path), text).unwrap();
    file("a.rs", "fn f() { target(); }");
    file("b.rs", "fn f() { target(); target(); }");
    file("x.sql", "select target();");
    file("x.md", "# target");
    file("x", "#!/usr/bin/env python\ntarget()");
    fs::File::create(dir.path().join("big.rs"))
        .unwrap()
        .set_len(5 * 1024 * 1024 + 1)
        .unwrap();
    std::os::unix::fs::symlink("a.rs", dir.path().join("link.rs")).unwrap();
    let pool = pool();
    let source =
        GraphSource::open_at(Some(dir.path()), dir.path(), &RootRules::default(), &pool).unwrap();
    let paths = source.paths();
    assert_eq!(paths, ["a.rs", "b.rs", "big.rs", "link.rs"].map(Path::new));
    let graph = build::build(
        &paths,
        &|i| source.read(i),
        build::Extract::Calls(build::QueryNames::callers("target")),
        Limits {
            calls_per_file: 1,
            parse_files: 4,
            parse_bytes: 128,
            per_file_parse_cap: 64,
            edges_total: 4,
            name_bytes: 6,
            ..Limits::default()
        },
        &pool,
    );
    let left_out: Vec<_> = graph
        .left_out
        .iter()
        .filter(|(_, count)| *count > 0)
        .map(|(reason, count)| (reason.key(), count))
        .collect();
    assert_eq!(left_out, [("too_large", 1), ("symlink", 1)]);
    assert_eq!(
        (
            source.not_code,
            graph.admitted,
            graph.files.len(),
            graph.unparsed.len()
        ),
        (3, 2, 1, 1)
    );
    assert_eq!(source.not_code + 2 + graph.admitted, source.candidates);
    assert_eq!(graph.files.len() + graph.unparsed.len(), graph.admitted);
}

#[test]
fn a_removed_candidate_is_left_out_on_the_next_contained_read() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.rs");
    fs::write(&path, "fn f() {}").unwrap();
    let source =
        GraphSource::open_at(Some(dir.path()), dir.path(), &RootRules::default(), &pool()).unwrap();
    assert!(matches!(source.read(0), Read::Text(_)));
    let graph = build::build(
        &source.paths(),
        &|i| source.read(i),
        build::Extract::Calls(build::QueryNames::callers("target")),
        Limits {
            parse_files: 0,
            ..Limits::default()
        },
        &pool(),
    );
    fs::remove_file(path).unwrap();
    assert_eq!(source.read(0), Read::LeftOut(LeftOut::Vanished));
    let walk = walk::callers(&graph, "target", 1, walk::Limits::default()).unwrap();
    let check = complete::check(&graph, &walk, complete::Limits::default(), None, |i| {
        source.read(i)
    });
    assert!(!check.complete);
    assert_eq!(check.rows["budget"].matched, 1);
    assert_eq!(check.now_left_out, 1);
}

#[test]
fn usage_read_checks_the_stamp_through_the_real_contained_reader() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.rs");
    let original = "fn caller() {\n    target();\r\n}\n";
    fs::write(&path, original).unwrap();
    let source =
        GraphSource::open_at(Some(dir.path()), dir.path(), &RootRules::default(), &pool()).unwrap();
    let graph = build::build(
        &source.paths(),
        &|i| source.read(i),
        build::Extract::Calls(build::QueryNames::callers("target")),
        Limits::default(),
        &pool(),
    );
    let stamp = Some(graph.files[0].stamp);
    assert_eq!(
        UsageRead::new(|i| source.read(i)).line(0, stamp, 2),
        Some(("    target();".to_owned(), 0))
    );
    fs::write(&path, original.replace("target", "caller")).unwrap();
    assert_eq!(UsageRead::new(|i| source.read(i)).line(0, stamp, 2), None);
}
