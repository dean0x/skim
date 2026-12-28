#![allow(clippy::unwrap_used)]

use super::*;
use crate::rivals::arms::Language;

fn parse(arm: Arm, class: Class, exit: Option<i32>, text: &str, err: &[u8]) -> Result<Vec<Item>> {
    with_paths(
        arm,
        class,
        exit,
        text,
        err,
        &["a.rs", "z.rs", "foo/bar.rs", "foo.rs", "colon:1", "colon"],
    )
}

fn with_paths(
    arm: Arm,
    class: Class,
    exit: Option<i32>,
    text: &str,
    err: &[u8],
    paths: &[&str],
) -> Result<Vec<Item>> {
    let invocation = Invocation::new(arm, class, Language::Rust, "foo").unwrap();
    parse_inner(
        &invocation,
        Path::new("/clone"),
        |p| paths.contains(&p),
        exit,
        text.as_bytes(),
        err,
    )
    .map(|parsed| parsed.answer.items)
}

#[test]
fn skim_excludes_a_frozen_holder_named_top() {
    let holder = tasks::Holder::Span(tasks::HolderSpan {
        name: "top".into(),
        line: 1,
        first_line: 1,
        end_line: 3,
    });
    let holders = [(('a'.to_string() + ".rs", 2), holder)].into();
    let excluded = skim::holder_exclusions(&holders, |_| Some("fn other() {}\n")).unwrap();
    assert_eq!(excluded.reason("a.rs", 2), Some("ambiguous top label"));
    assert_eq!(excluded.reason("a.rs", 3), None);
}

#[test]
fn skim_excludes_module_rows_in_a_file_with_an_oracle_top_declaration() {
    let holders = [
        (
            ("a.rs".into(), 3),
            tasks::Holder::Module(tasks::Module::Module),
        ),
        (
            ("z.rs".into(), 3),
            tasks::Holder::Module(tasks::Module::Module),
        ),
    ]
    .into();
    let excluded = skim::holder_exclusions(&holders, |path| {
        Some(if path == "a.rs" {
            "fn top() {}\n\nfoo();\n"
        } else {
            "// fn top() {}\n\nfoo();\n"
        })
    })
    .unwrap();
    assert_eq!(excluded.reason("a.rs", 3), Some("ambiguous top label"));
    assert_eq!(excluded.reason("z.rs", 3), None);
}

const RG_EMPTY: &str =
    "{\"type\":\"summary\",\"data\":{\"stats\":{\"matched_lines\":0,\"matches\":0}}}\n";
const RG_ONE: &str =
    "{\"type\":\"summary\",\"data\":{\"stats\":{\"matched_lines\":1,\"matches\":1}}}\n";
const PROBE_HEAD: &str = "Pattern: foo\nPath: /clone\n";
const PROBE_FOOT: &str = "Total bytes returned: 100\nTotal tokens returned: 30\n\n💡 Tip: Use `probe extract <file>:<line>` to see full function/class context for any result above\n";

#[test]
fn empty_requires_its_exact_exit_and_evidence() {
    for (arm, class, exit, stdout, stderr) in [
        (
            Arm::Skim,
            Class::Lookup,
            1,
            "",
            &b"skim search: no match for \"foo\" (3 files searched, 0 left out)\n"[..],
        ),
        (Arm::Rg, Class::Multi, 1, RG_EMPTY, &[][..]),
        (Arm::AstGrep, Class::Lookup, 0, "", &[][..]),
        (Arm::AstGrep, Class::Multi, 1, "", &[][..]),
        (Arm::Probe, Class::Clash, 0, "", &[][..]),
        (
            Arm::Probe,
            Class::NoAnswer,
            0,
            "Pattern: foo\nPath: /clone\nNo results found.\n\n💡 Tips to improve your search:\n  - Try synonyms or related terms (e.g., \"fetch\" instead of \"get\")\n  - Use broader terms without AND operators\n  - Check spelling of function/class names\n  - Remove file type filters to search all files\n  - Use exact:false (default) for stemming, or exact:true for precise symbol lookup\n",
            &b"note\n"[..],
        ),
    ] {
        assert_eq!(
            parse(arm, class, Some(exit), stdout, stderr),
            Ok(Vec::new()),
            "{arm:?} {class:?}"
        );
        assert_eq!(
            parse(arm, class, Some(99), stdout, stderr),
            Err(ArmError::Exit(99))
        );
        assert!(matches!(
            parse(arm, class, Some(exit), "garbage\n", stderr),
            Err(ArmError::Parse { .. })
        ));
    }
    for (arm, class, exit, stderr) in [
        (Arm::Rg, Class::Multi, 1, &[][..]),
        (Arm::Skim, Class::Lookup, 1, &b"unrelated diagnostic"[..]),
        (Arm::AstGrep, Class::Lookup, 0, &b"unrelated diagnostic"[..]),
        (Arm::AstGrep, Class::Multi, 1, &b"unrelated diagnostic"[..]),
        (Arm::Probe, Class::Clash, 0, &b"unrelated diagnostic"[..]),
        (Arm::Probe, Class::NoAnswer, 0, &[][..]),
    ] {
        assert_eq!(
            parse(arm, class, Some(exit), "", stderr),
            Err(ArmError::Parse { byte: 0 })
        );
    }
    assert_eq!(
        parse(Arm::Probe, Class::Clash, Some(1), "", &[]),
        Err(ArmError::Exit(1))
    );
    assert_eq!(
        parse(Arm::AstGrep, Class::Lookup, Some(1), "", &[]),
        Err(ArmError::Exit(1))
    );
    assert_eq!(
        parse(Arm::Skim, Class::Multi, None, "", &[]),
        Err(ArmError::Signal)
    );
}

#[test]
fn rg_reads_match_and_checks_summary() {
    let prefix = "{\"type\":\"begin\",\"data\":{\"path\":{\"text\":\"./a.rs\"}}}\n{\"type\":\"match\",\"data\":{\"path\":{\"bytes\":\"Li9hLnJz\"},\"lines\":{\"bytes\":\"Zm9v/w==\"},\"line_number\":103}}\n{\"type\":\"end\",\"data\":{\"path\":{\"text\":\"./a.rs\"}}}\n";
    let items = parse(
        Arm::Rg,
        Class::Multi,
        Some(0),
        &format!("{prefix}{RG_ONE}"),
        &[],
    )
    .unwrap();
    assert_eq!(
        (&items[0].path[..], items[0].line, items[0].stdout_line),
        ("a.rs", 103, 2)
    );
    assert_eq!(
        parse(Arm::Rg, Class::Multi, Some(0), prefix, &[]),
        Err(ArmError::Parse { byte: prefix.len() })
    );
    assert!(
        parse(
            Arm::Rg,
            Class::Multi,
            Some(0),
            &format!("{prefix}{RG_EMPTY}"),
            &[]
        )
        .is_err()
    );
}

#[test]
fn rg_rejects_begin_on_no_match_exit() {
    let begin = r#"{"type":"begin","data":{"path":{"text":"a.rs"}}}"#;
    let end = r#"{"type":"end","data":{"path":{"text":"a.rs"}}}"#;
    for (prefix, expected) in [
        (String::new(), Ok(Vec::new())),
        (
            format!("{begin}\n{end}\n"),
            Err(ArmError::Parse { byte: 0 }),
        ),
    ] {
        assert_eq!(
            parse(
                Arm::Rg,
                Class::Multi,
                Some(1),
                &format!("{prefix}{RG_EMPTY}"),
                &[]
            ),
            expected
        );
    }
}

#[test]
fn rg_bounds_base64_before_decode() {
    let encoded = "YWFh".repeat(MAX_BASE64_BYTES / 4 + 1);
    let begin = "{\"type\":\"begin\",\"data\":{\"path\":{\"text\":\"a.rs\"}}}\n";
    let end = "{\"type\":\"end\",\"data\":{\"path\":{\"text\":\"a.rs\"}}}\n";
    let output = format!(
        "{begin}{{\"type\":\"match\",\"data\":{{\"path\":{{\"text\":\"a.rs\"}},\"lines\":{{\"bytes\":\"{encoded}\"}},\"line_number\":1}}}}\n{end}{RG_ONE}"
    );
    assert_eq!(
        parse(Arm::Rg, Class::Multi, Some(0), &output, &[]),
        Err(ArmError::Parse { byte: begin.len() })
    );
}

#[test]
fn parsed_sites_require_relative_universe_paths() {
    for path in [
        "/different/a.rs",
        "../a.rs",
        "missing.rs",
        "/clone-other/a.rs",
        "/clone/../a.rs",
        "/clone//a.rs",
    ] {
        let error = parse(
            Arm::Probe,
            Class::Clash,
            Some(0),
            &format!("{path}:1:foo\n"),
            &[],
        );
        assert_eq!(error, Err(ArmError::Parse { byte: 0 }), "{path}");
    }
    assert_eq!(
        with_paths(
            Arm::Probe,
            Class::Clash,
            Some(0),
            "../a.rs:1:foo\n",
            &[],
            &["../a.rs"]
        ),
        Err(ArmError::Parse { byte: 0 })
    );
    for path in ["/clone/a.rs", "..", "missing.rs"] {
        let output = format!(
            "{{\"file\":\"{path}\",\"range\":{{\"start\":{{\"line\":0}},\"end\":{{\"line\":0}}}},\"text\":\"foo\"}}\n"
        );
        assert_eq!(
            parse(Arm::AstGrep, Class::Lookup, Some(0), &output, &[]),
            Err(ArmError::Parse { byte: 0 })
        );
    }
}

#[test]
fn path_cap_applies_even_to_a_universe_key() {
    let long = "a".repeat(MAX_PATH_BYTES + 1);
    let output = format!("{long}:1:foo\n");
    assert_eq!(
        with_paths(Arm::Probe, Class::Clash, Some(0), &output, &[], &[&long]),
        Err(ArmError::Parse { byte: 0 })
    );
}

#[test]
fn record_cap_rejects_the_first_excess_record() {
    let row = "a.rs:1:foo\n";
    let output = row.repeat(MAX_RECORDS + 1);
    assert_eq!(
        parse(Arm::Probe, Class::Clash, Some(0), &output, &[]),
        Err(ArmError::Parse {
            byte: row.len() * MAX_RECORDS
        })
    );
}

#[test]
fn compact_groups_cannot_exceed_the_site_cap() {
    let header = "def: none in labelled files\ncalls: 20001 lines in 1 file (line numbers only; --full adds the text)\n";
    let lines = format!("{}1", "1,".repeat(MAX_RECORDS));
    let text = format!(
        "{header}a.rs:{lines}\ntotal: 20001 lines in 1 file, all listed or counted; 2 files searched, 0 left out\n"
    );
    assert_eq!(
        parse(Arm::Skim, Class::Clash, Some(0), &text, &[]),
        Err(ArmError::Parse { byte: header.len() })
    );
}

#[test]
fn parse_output_rejects_a_cap_hit_before_reading_valid_sites() {
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    use rskim_research::clone::{CapHit, OutputStream};

    use crate::scoreboard::{
        test_support::FixtureRepo,
        universe::{GitIsolation, text_universe},
    };

    let repo = FixtureRepo::new();
    repo.write("a.rs", "foo()\n");
    let root = repo.root().canonicalize().unwrap();
    let universe = text_universe(&root, &GitIsolation::new(repo.home())).unwrap();
    let invocation = Invocation::new(Arm::Probe, Class::Clash, Language::Rust, "foo").unwrap();
    let output = CappedOutput {
        status: ExitStatus::from_raw(0),
        stdout: b"a.rs:1:foo()\n".to_vec(),
        stderr: Vec::new(),
        cap_hit: None,
    };

    let parsed = parse_output(&invocation, &root, &universe, &output).unwrap();
    assert_eq!(parsed.answer.items.len(), 1);
    let site = &parsed.answer.items[0];
    assert_eq!((site.path.as_str(), site.line), ("a.rs", 1));

    let capped = CappedOutput {
        cap_hit: Some(CapHit {
            stream: OutputStream::Stdout,
            limit: output.stdout.len(),
        }),
        ..output
    };
    assert!(matches!(
        parse_output(&invocation, &root, &universe, &capped),
        Err(ArmError::OutputCap)
    ));
}

#[test]
fn grep_requires_one_valid_path_line_split() {
    let output = "colon:1:2:foo\n";
    assert_eq!(
        parse(Arm::Probe, Class::Clash, Some(0), output, &[]),
        Err(ArmError::Parse { byte: 0 })
    );
}

#[test]
fn probe_refuses_a_link_path_outside_the_text_universe() {
    let text = format!(
        "{PROBE_HEAD}File: /clone/HomebrewFormula/ripgrep-bin.rb\nLines: 2-2\n```rb\nfoo\n```\nFound 1 search results\n{PROBE_FOOT}"
    );
    let error = with_paths(
        Arm::Probe,
        Class::Lookup,
        Some(0),
        &text,
        &[],
        &["pkg/brew/ripgrep-bin.rb"],
    )
    .unwrap_err();
    assert_eq!(error.to_string(), "path outside the universe");
}

#[test]
fn probe_plain_uses_range_to_read_body_even_with_fence_and_header() {
    let text = format!(
        "{PROBE_HEAD}File: /clone/z.rs\nLines: 4-6\n```rs\n```\nFile: /outside/not-a-header\nfoo()\n```\nFile: /clone/a.rs\nLines: 2-2\n```rs\nfn foo() {{}}\n```\nFound 2 search results\n{PROBE_FOOT}"
    );
    let items = parse(Arm::Probe, Class::Lookup, Some(0), &text, &[]).unwrap();
    assert_eq!(
        items.iter().map(|i| i.path.as_str()).collect::<Vec<_>>(),
        ["z.rs", "a.rs"]
    );
    assert_eq!(
        items[0].span,
        Some(Span {
            first: 4,
            last: 6,
            delivered_at: Some(8)
        })
    );
    assert!(
        parse(
            Arm::Probe,
            Class::Lookup,
            Some(0),
            &text.replace("4-6", "4-7"),
            &[]
        )
        .is_err()
    );
}

#[test]
fn probe_lookup_needs_the_range_line_to_locate_a_declaration() {
    let text = format!(
        "{PROBE_HEAD}File: /clone/z.rs\nLines: 4-4\n```rs\nfn foo() {{}}\n```\nFound 1 search results\n{PROBE_FOOT}"
    );
    let items = parse(Arm::Probe, Class::Lookup, Some(0), &text, &[]).unwrap();
    let line = items[0].stdout_line;
    assert_eq!(text.lines().nth(line - 1), Some("Lines: 4-4"));
}

#[test]
fn native_order_and_token_cut_follow_the_physical_probe_output() {
    let long = "word ".repeat(2400);
    let text = format!(
        "{PROBE_HEAD}File: /clone/z.rs\nLines: 1-1\n```rs\n{long}\n```\nFile: /clone/a.rs\nLines: 2-2\n```rs\nfn foo() {{}}\n```\nFound 2 search results\n{PROBE_FOOT}"
    );
    let invocation = Invocation::new(Arm::Probe, Class::Lookup, Language::Rust, "foo").unwrap();
    let parsed = parse_inner(
        &invocation,
        Path::new("/clone"),
        |p| matches!(p, "z.rs" | "a.rs"),
        Some(0),
        text.as_bytes(),
        &[],
    )
    .unwrap();
    let cuts = crate::rivals::tokens::measure(parsed.budget, b"")
        .unwrap()
        .stdout;
    let paths = |limit: usize| {
        parsed
            .answer
            .items
            .iter()
            .filter(|item| item.stdout_line <= limit)
            .map(|item| item.path.as_str())
            .collect::<Vec<_>>()
    };
    assert_eq!(paths(cuts.at_2000), ["z.rs"]);
    assert_eq!(paths(cuts.at_8000), ["z.rs", "a.rs"]);
}

#[test]
fn probe_outline_accepts_the_live_footer_after_grouped_results() {
    // Flask's has_level_handler reports five results grouped in two file blocks.
    let text = "Pattern: has_level_handler\nPath: /clone\n---\nFile: /clone/src/flask/logging.py\n\n31   def has_level_handler(logger: logging.Logger) -> bool:\n\n---\nFile: /clone/tests/test_logging.py\n\n83       assert not has_level_handler(logger)\n\nFound 5 search results\nTotal bytes returned: 1442\nTotal tokens returned: 404\n\n💡 Tip: Use `probe extract <file>:<line>` to see full function/class context for any result above\n";
    let invocation = Invocation::new(
        Arm::Probe,
        Class::Multi,
        Language::Python,
        "has_level_handler",
    )
    .unwrap();
    let answer = parse_inner(
        &invocation,
        Path::new("/clone"),
        |path| ["src/flask/logging.py", "tests/test_logging.py"].contains(&path),
        Some(0),
        text.as_bytes(),
        b"",
    );
    assert_eq!(
        answer.map(|p| p
            .answer
            .items
            .into_iter()
            .map(|i| i.line)
            .collect::<Vec<_>>()),
        Ok(vec![31, 83])
    );
}

#[test]
fn probe_outline_uses_numbered_hits_and_never_fills_gaps() {
    let text = format!(
        "{PROBE_HEAD}---\nFile: /clone/z.rs\n\n2    FOO()\n...\n90   context\n\n---\nFile: /clone/a.rs\n\n1   foo()\n\nFound 2 search results\n{PROBE_FOOT}"
    );
    let items = parse(Arm::Probe, Class::Multi, Some(0), &text, &[]).unwrap();
    assert_eq!(
        items
            .into_iter()
            .map(|i| (i.path, i.line))
            .collect::<Vec<_>>(),
        [("z.rs".into(), 2), ("z.rs".into(), 90), ("a.rs".into(), 1)]
    );
    assert!(
        parse(
            Arm::Probe,
            Class::Multi,
            Some(0),
            &text.replace("...", "malformed"),
            &[]
        )
        .is_err()
    );
}

#[test]
fn ast_grep_uses_zero_based_range_and_only_lookup_claims_span() {
    let text = "{\"file\":\"z.rs\",\"range\":{\"start\":{\"line\":411},\"end\":{\"line\":414}},\"text\":\"fn foo() {\\n  x();\\n  y();\\n}\"}\n";
    let item = |class| {
        parse(Arm::AstGrep, class, Some(0), text, &[])
            .unwrap()
            .remove(0)
    };
    assert_eq!(item(Class::Lookup).line, 412);
    assert_eq!(
        item(Class::Lookup).span,
        Some(Span {
            first: 412,
            last: 415,
            delivered_at: Some(1)
        })
    );
    assert_eq!(item(Class::Multi).span, None);
}

/// Tie the recorded corpus match to the current command without a live tool in CI.
#[test]
fn ast_grep_transcript_covers_a_function_variable_inside_a_block() {
    use crate::scoreboard::golden::parse_golden;

    let golden = parse_golden(include_str!("../../scoreboard/golden/zod.toml")).unwrap();
    let entry = golden.lookups.iter().find(|e| e.id == "zod-U11").unwrap();
    assert_eq!(entry.query, "handleParsed");
    let invocation = Invocation::new(
        Arm::AstGrep,
        Class::Lookup,
        Language::TypeScript,
        &entry.query,
    )
    .unwrap();
    assert_eq!(
        invocation.template_sha256(),
        "bdd6b3bfd6e1528ba74f2e8ec395b105884ff3d7a0ce3df46cfd0beca9d9a240",
        "zod-U11: the current template must match the recorded ast-grep run"
    );

    let def = &entry.def;
    let parsed = parse_inner(
        &invocation,
        Path::new("/clone"),
        |path| path == def.path,
        Some(0),
        include_bytes!("../../scoreboard/rivals/zod-U11.jsonl"),
        &[],
    )
    .unwrap();
    let items = parsed.answer.items;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].line, def.line);
    assert_eq!(
        items[0].span,
        Some(Span {
            first: def.first_line,
            last: def.end_line,
            delivered_at: Some(1),
        })
    );
}

#[test]
fn skim_reads_module_holder_assignment_and_definition_name_line() {
    let text = "def z.rs:1-3 (name at 2): fn foo()\ndef a.rs:5-7: fn foo()\ncalls: 2 lines in 2 files\nz.rs:11: [test_one] (def 2) foo()\na.rs:8: [top] foo()\nother: 1 comment lines (--all lists them)\ntotal: 5 lines in 2 files, all listed or counted; 2 files searched, 0 left out\n";
    let items = parse(Arm::Skim, Class::Clash, Some(0), text, &[]).unwrap();
    assert_eq!(items.len(), 4);
    assert_eq!(items[0].line, 2);
    assert_eq!(
        (items[2].holder.as_ref(), items[2].assignment),
        (Some(&Holder::Name("test_one".into())), Some(2))
    );
    assert_eq!(items[3].holder, Some(Holder::Module));
}

#[test]
fn skim_accepts_octal_path_escapes_and_rejects_invalid_escapes() {
    let calls = "calls: 1 line in 1 file\n";
    let total = "total: 1 line in 1 file, all listed or counted; 1 files searched, 0 left out\n";
    let paths = ["a\u{1}b.rs", "a9.rs", r"a\9.rs"];
    for (quoted, expected) in [
        (r#""a\001b.rs""#, Ok(vec![("a\u{1}b.rs".into(), 3)])),
        (r#""a\9.rs""#, Err(ArmError::Parse { byte: calls.len() })),
    ] {
        let text = format!("{calls}{quoted}:3: [top] foo()\n{total}");
        let result =
            with_paths(Arm::Skim, Class::Clash, Some(0), &text, &[], &paths).map(|items| {
                items
                    .into_iter()
                    .map(|item| (item.path, item.line))
                    .collect::<Vec<_>>()
            });
        assert_eq!(result, expected, "{quoted}");
    }
}

#[test]
fn skim_noncompact_paths_do_not_remove_an_assignment_suffix() {
    let lines = "calls: 1 line in 1 file\n";
    let total = "total: 1 line in 1 file, all listed or counted; 2 files searched, 0 left out\n";
    let call = format!("{lines}a.rs (def 1):2: [top] foo()\n{total}");
    let definition = format!("def a.rs (def 1):2-3: fn foo()\n{total}");
    assert_eq!(
        parse(Arm::Skim, Class::Clash, Some(0), &call, &[]),
        Err(ArmError::Parse { byte: lines.len() })
    );
    assert_eq!(
        parse(Arm::Skim, Class::Clash, Some(0), &definition, &[]),
        Err(ArmError::Parse { byte: 0 })
    );
}

#[test]
fn skim_reads_compact_path_groups_and_requires_a_total() {
    let text = "def: none in labelled files\ncalls: 4 lines in 1 file (line numbers only; --full adds the text)\na.rs (def 1): 2,3,5\na.rs: 7\ntotal: 4 lines in 1 file, all listed or counted; 9 files searched, 0 left out\n";
    let items = parse(Arm::Skim, Class::Clash, Some(0), text, &[]).unwrap();
    assert_eq!(
        items
            .iter()
            .map(|i| (i.line, i.assignment, i.stdout_line))
            .collect::<Vec<_>>(),
        [
            (2, Some(1), 3),
            (3, Some(1), 3),
            (5, Some(1), 3),
            (7, None, 4)
        ]
    );
    assert!(
        parse(
            Arm::Skim,
            Class::Clash,
            Some(0),
            text.lines().take(4).collect::<Vec<_>>().join("\n").as_str(),
            &[]
        )
        .is_err()
    );
}

#[test]
fn skim_accepts_counted_macro_definition_misses_without_a_site() {
    let rest = "calls: 1 line in 1 file\na.rs:3: [top] foo()\ntotal: 1 line in 1 file, all listed or counted; 2 files searched, 0 left out\n";
    for note in [
        "1 macro block in 1 file not read",
        "2 macro blocks in 1 file not read",
        "3 macro blocks in 2 files not read",
    ] {
        let text = format!("def: none found; {note}\n{rest}");
        let items = parse(Arm::Skim, Class::Clash, Some(0), &text, &[]).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].line, 3);
    }
}

#[test]
fn skim_rejects_malformed_macro_definition_misses() {
    let rest = "total: 1 line in 1 file, all listed or counted; 1 files searched, 0 left out\n";
    for note in [
        "1 macro blocks in 1 file not read",
        "2 macro blocks in 1 files not read",
        "0 macro blocks in 0 files not read",
        "1 macro block in 2 files not read",
        "1 macro block in 1 file not read: extra text",
    ] {
        let text = format!("def: none found; {note}\n{rest}");
        assert_eq!(
            parse(Arm::Skim, Class::Clash, Some(0), &text, &[]),
            Err(ArmError::Parse { byte: 0 }),
            "{note}"
        );
    }
}

#[test]
fn skim_total_cannot_be_smaller_than_the_listed_site_count() {
    let prefix = "def a.rs:1-1: fn foo()\ncalls: 1 line in 1 file\na.rs:3: [top] foo()\n";
    for (total, expected) in [
        ("2 lines", Ok(2)),
        ("1 line", Err(ArmError::Parse { byte: prefix.len() })),
    ] {
        let text = format!(
            "{prefix}total: {total} in 1 file, all listed or counted; 1 files searched, 0 left out\n"
        );
        assert_eq!(
            parse(Arm::Skim, Class::Clash, Some(0), &text, &[]).map(|sites| sites.len()),
            expected
        );
    }
}

#[test]
fn skim_lookup_requires_a_marker_within_the_body_line_cap() {
    let header = "def a.rs:1-450:\n";
    let line = "    step();\n";
    let total = "total: 1 line in 1 file, all listed or counted; 1 files searched, 0 left out\n";
    let cap_byte = header.len() + 200 * line.len();
    // Match the exact text in skim's def_line_cap_reserves_space_for_the_exact_hidden_count.
    for (lines, marker, expected) in [
        (
            199,
            "[skim] lines elided beyond 199 of 450 — use skim FILE --symbol NAME\n",
            Ok(vec![Some(Span {
                first: 1,
                last: 450,
                delivered_at: None,
            })]),
        ),
        (200, "", Err(ArmError::Parse { byte: cap_byte })),
        (
            200,
            "[skim] lines elided beyond 200 of 450 — use skim FILE --symbol NAME\n",
            Err(ArmError::Parse { byte: cap_byte }),
        ),
    ] {
        let text = format!("{header}{}{marker}{total}", line.repeat(lines));
        let result = parse(Arm::Skim, Class::Lookup, Some(0), &text, &[])
            .map(|sites| sites.into_iter().map(|site| site.span).collect::<Vec<_>>());
        assert_eq!(result, expected, "{lines} body lines before {marker:?}");
    }
}

#[test]
fn skim_lookup_distinguishes_delivered_body_from_declared_span() {
    let prefix = "def a.rs:4-6:\nfn foo() {\n    // context\n";
    let total = "total: 1 line in 1 file, all listed or counted; 2 files searched, 0 left out\n";
    let delivered = parse(
        Arm::Skim,
        Class::Lookup,
        Some(0),
        &format!("{prefix}}}\n{total}"),
        &[],
    )
    .unwrap();
    assert_eq!(
        delivered[0].span,
        Some(Span {
            first: 4,
            last: 6,
            delivered_at: Some(4)
        })
    );
    let elided = parse(
        Arm::Skim,
        Class::Lookup,
        Some(0),
        &format!(
            "{prefix}[skim] lines elided beyond 2 of 3 — use skim FILE --symbol NAME\n{total}"
        ),
        &[],
    )
    .unwrap();
    assert_eq!(
        elided[0].span,
        Some(Span {
            first: 4,
            last: 6,
            delivered_at: None
        })
    );
}
