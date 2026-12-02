use super::*;
use crate::rivals::{parse::Span, tasks::HolderSpan};
use std::borrow::Cow;

fn item(path: &str, line: u32, stdout_line: usize) -> Item {
    Item {
        path: path.into(),
        line,
        stdout_line,
        span: None,
        holder: None,
        assignment: None,
    }
}

fn answer(items: Vec<Item>) -> Answer {
    Answer {
        empty: items.is_empty(),
        items,
    }
}

fn lookup() -> Truth<'static> {
    Truth::Lookup {
        def: Cow::Owned(LookupDef {
            path: "a".into(),
            line: 3,
            first_line: 2,
            end_line: 4,
        }),
        sites: None,
    }
}

fn multi() -> Truth<'static> {
    Truth::Multi {
        sites: Cow::Owned(vec![
            RefSite {
                path: "a".into(),
                line: 1,
                role: SiteRole::Def,
            },
            RefSite {
                path: "a".into(),
                line: 2,
                role: SiteRole::Call,
            },
            RefSite {
                path: "b".into(),
                line: 1,
                role: SiteRole::Import,
            },
            RefSite {
                path: "b".into(),
                line: 2,
                role: SiteRole::Comment,
            },
            RefSite {
                path: "b".into(),
                line: 3,
                role: SiteRole::String,
            },
        ]),
    }
}

fn scores(arm: Arm, truth: &Truth<'_>, answer: &Answer) -> Retrieval {
    retrieval(
        arm.capabilities(),
        truth,
        answer,
        Cuts {
            at_2000: 1,
            at_8000: 2,
        },
    )
}

#[test]
fn file_and_line_metrics_deduplicate_and_use_their_own_denominators() {
    let truth = BTreeSet::from([("a", 1), ("a", 2), ("b", 1), ("b", 2)]);
    let gold = compare(&truth, &truth);
    assert_eq!(
        (
            gold.file_recall,
            gold.file_precision,
            gold.line_recall,
            gold.line_precision
        ),
        (1., 1., 1., 1.)
    );
    let empty = compare(&truth, &BTreeSet::new());
    assert_eq!(
        (
            empty.file_recall,
            empty.file_precision,
            empty.line_recall,
            empty.line_precision
        ),
        (0., 0., 0., 0.)
    );
    let partial = compare(
        &truth,
        &BTreeSet::from([("a", 1), ("a", 1), ("a", 99), ("c", 1)]),
    );
    assert_eq!(
        (
            partial.file_recall,
            partial.file_precision,
            partial.line_recall,
            partial.line_precision
        ),
        (0.5, 0.5, 0.25, 1. / 3.)
    );
}

#[test]
fn empty_truth_recall_has_an_explicit_zero_rule() {
    assert_eq!(
        compare(&BTreeSet::new(), &BTreeSet::from([("a", 1)])).line_recall,
        0.
    );
}

#[test]
fn multi_scores_both_truths_and_cuts_on_physical_line_order() {
    let result = scores(
        Arm::Rg,
        &multi(),
        &answer(vec![
            item("b", 1, 3),
            item("a", 1, 2),
            item("b", 2, 1),
            item("b", 3, 4),
        ]),
    );
    let Retrieval::Multi {
        all_sites,
        code_sites,
    } = result
    else {
        panic!("multi result required")
    };
    assert_eq!(
        (
            all_sites.full.line_recall,
            all_sites.full.line_precision,
            all_sites.recall.at_2000,
            all_sites.recall.at_8000
        ),
        (4. / 5., 1., 1. / 5., 2. / 5.)
    );
    assert_eq!(
        (
            code_sites.full.line_recall,
            code_sites.full.line_precision,
            code_sites.recall.at_2000,
            code_sites.recall.at_8000
        ),
        (2. / 3., 0.5, 0., 1. / 3.)
    );
}

#[test]
fn no_answer_requires_an_explicit_empty_result_without_items() {
    let truth = Truth::NoAnswer(tasks::NearMiss::OneLetterVariant);
    let score = |answer| scores(Arm::Skim, &truth, &answer);
    assert_eq!(
        score(answer(vec![])),
        Retrieval::NoAnswer {
            correctly_empty: true
        }
    );
    assert_eq!(
        score(Answer {
            empty: false,
            items: vec![]
        }),
        Retrieval::NoAnswer {
            correctly_empty: false
        }
    );
    assert_eq!(
        score(Answer {
            empty: true,
            items: vec![item("a", 2, 1)]
        }),
        Retrieval::NoAnswer {
            correctly_empty: false
        }
    );
}

#[test]
fn lookup_locates_inside_the_span_and_requires_whole_delivered_body() {
    let mut hit = item("a", 2, 1);
    hit.span = Some(Span {
        first: 2,
        last: 4,
        delivered_at: Some(2),
    });
    let Retrieval::Lookup {
        located, delivered, ..
    } = scores(Arm::Skim, &lookup(), &answer(vec![hit]))
    else {
        panic!("lookup result required")
    };
    assert_eq!(
        located,
        AtCuts {
            full: true,
            at_2000: true,
            at_8000: true
        }
    );
    assert_eq!(
        delivered,
        Some(AtCuts {
            full: true,
            at_2000: false,
            at_8000: true
        })
    );
}

#[test]
fn lookup_rejects_other_paths_outside_lines_and_partial_bodies() {
    let mut items = vec![item("b", 2, 1), item("a", 1, 2), item("a", 5, 3)];
    items[0].span = Some(Span {
        first: 2,
        last: 4,
        delivered_at: Some(1),
    });
    items[1].span = Some(Span {
        first: 1,
        last: 4,
        delivered_at: Some(2),
    });
    let Retrieval::Lookup {
        located, delivered, ..
    } = scores(Arm::Skim, &lookup(), &answer(items))
    else {
        panic!("lookup result required")
    };
    assert_eq!(located, AtCuts::default());
    assert_eq!(delivered, Some(AtCuts::default()));
    for span in [
        Span {
            first: 3,
            last: 4,
            delivered_at: Some(1),
        },
        Span {
            first: 2,
            last: 3,
            delivered_at: Some(1),
        },
        Span {
            first: 2,
            last: 4,
            delivered_at: None,
        },
    ] {
        let mut hit = item("a", 3, 1);
        hit.span = Some(span);
        let Retrieval::Lookup { delivered, .. } = scores(Arm::Skim, &lookup(), &answer(vec![hit]))
        else {
            panic!("lookup result required")
        };
        assert_eq!(delivered, Some(AtCuts::default()));
    }
}

#[test]
fn lookup_distinguishes_an_undeclared_span_from_missing_span_data() {
    let answer = answer(vec![item("a", 3, 3)]);
    let Retrieval::Lookup {
        located, delivered, ..
    } = scores(Arm::Rg, &lookup(), &answer)
    else {
        panic!("lookup result required")
    };
    assert_eq!(
        located,
        AtCuts {
            full: true,
            at_2000: false,
            at_8000: false
        }
    );
    assert_eq!(delivered, None);
    let Retrieval::Lookup { delivered, .. } = scores(Arm::Probe, &lookup(), &answer) else {
        panic!("lookup result required")
    };
    assert_eq!(delivered, Some(AtCuts::default()));
}

#[test]
fn lookup_line_truth_uses_name_line_or_the_full_frozen_set() {
    let hits = answer(vec![item("a", 3, 1), item("a", 2, 2)]);
    let mut truth = lookup();
    let Retrieval::Lookup { sites: seen, .. } = scores(Arm::Rg, &truth, &hits) else {
        panic!("lookup result required")
    };
    if let Truth::Lookup { sites, .. } = &mut truth {
        *sites = Some(BTreeSet::from([
            ("a".into(), 3),
            ("a".into(), 2),
            ("b".into(), 9),
        ]));
    }
    let Retrieval::Lookup { sites: held, .. } = scores(Arm::Rg, &truth, &hits) else {
        panic!("lookup result required")
    };
    assert_eq!(
        (
            seen.line_recall,
            seen.line_precision,
            held.line_recall,
            held.line_precision
        ),
        (1., 0.5, 2. / 3., 1.)
    );
}

fn clash(split: ClashSplit) -> Truth<'static> {
    let def = if split == ClashSplit::Exact {
        CallDef::Index(0)
    } else {
        CallDef::Unassigned(crate::scoreboard::golden::Unassigned::Unassigned)
    };
    Truth::Clash {
        defs: Cow::Owned(vec![
            DefSite {
                path: "a".into(),
                line: 1,
            },
            DefSite {
                path: "b".into(),
                line: 2,
            },
        ]),
        calls: Cow::Owned(vec![
            ClashCall {
                path: "a".into(),
                line: 4,
                def,
            },
            ClashCall {
                path: "a".into(),
                line: 5,
                def,
            },
            ClashCall {
                path: "a".into(),
                line: 6,
                def,
            },
        ]),
        split,
        sites: None,
    }
}

fn assigned(path: &str, line: u32, def: u32) -> Item {
    Item {
        assignment: Some(def),
        ..item(path, line, 1)
    }
}

#[test]
fn exact_split_counts_coverage_separately_from_wrong_and_surplus_assignments() {
    let answer = answer(vec![
        assigned("a", 4, 1),
        assigned("a", 4, 1),
        assigned("a", 5, 2),
        assigned("b", 4, 1),
        assigned("a", 8, 1),
    ]);
    let Retrieval::Clash { assignments, .. } =
        scores(Arm::Skim, &clash(ClashSplit::Exact), &answer)
    else {
        panic!("clash result required")
    };
    assert_eq!(
        assignments,
        Some(Assignments::Exact {
            coverage: 2. / 3.,
            errors: 3
        })
    );
}

#[test]
fn exact_split_without_assignments_gets_zero_coverage_not_na() {
    let answer = answer(vec![item("a", 4, 1)]);
    let Retrieval::Clash { assignments, .. } =
        scores(Arm::Skim, &clash(ClashSplit::Exact), &answer)
    else {
        panic!("clash result required")
    };
    assert_eq!(
        assignments,
        Some(Assignments::Exact {
            coverage: 0.,
            errors: 0
        })
    );
}

#[test]
fn none_split_scores_only_a_capable_arm_and_checks_every_assignment() {
    let truth = clash(ClashSplit::None);
    for (arm, answer, expected) in [
        (
            Arm::Skim,
            answer(vec![]),
            Some(Assignments::None {
                correctly_unsplit: true,
            }),
        ),
        (
            Arm::Skim,
            answer(vec![assigned("b", 99, 3)]),
            Some(Assignments::None {
                correctly_unsplit: false,
            }),
        ),
        (Arm::Rg, answer(vec![]), None),
    ] {
        let Retrieval::Clash { assignments, .. } = scores(arm, &truth, &answer) else {
            panic!("clash result required")
        };
        assert_eq!(assignments, expected);
    }
}

#[test]
fn probe_grep_shuffles_to_the_same_answer_in_rg_path_order() {
    use super::super::{
        arms::{Class, Invocation, Language},
        parse::parse_output,
        tokens::{self, BudgetInput},
    };
    use crate::scoreboard::{
        test_support::FixtureRepo,
        universe::{GitIsolation, text_universe},
    };
    use rskim_research::clone::CappedOutput;
    use std::os::unix::process::ExitStatusExt;

    let repo = FixtureRepo::new();
    for path in ["foo.rs", "foo/bar.rs"] {
        repo.write(path, "foo\nfoo\nfoo\nfoo\n");
    }
    repo.commit_all("clash fixture");
    let root = repo.root().canonicalize().unwrap();
    let universe = text_universe(&root, &GitIsolation::new(repo.home())).unwrap();
    let invocation = Invocation::new(Arm::Probe, Class::Clash, Language::Rust, "foo").unwrap();
    let first = format!("{}/foo/bar.rs:1:foo\n", root.display());
    let second = format!("./foo/bar.rs:3:foo{}\n", " word".repeat(2200));
    let third = format!("foo.rs:2:foo{}\n", " word".repeat(6500));
    let ordered = [first.as_str(), &second, &third, "./foo.rs:4:foo"];
    let truth = [
        ("foo/bar.rs", 1),
        ("foo/bar.rs", 3),
        ("foo.rs", 2),
        ("foo.rs", 4),
    ]
    .into();
    let trial = |records: [&str; 4]| {
        let output = CappedOutput {
            status: std::process::ExitStatus::from_raw(0),
            stdout: records.concat().into_bytes(),
            stderr: vec![],
            cap_hit: None,
        };
        let parsed = parse_output(&invocation, &root, &universe, &output).unwrap();
        let exact_bytes =
            matches!(&parsed.budget, BudgetInput::Ordered(records) if records == &ordered);
        let cuts = tokens::measure(parsed.budget, &output.stderr)
            .unwrap()
            .stdout;
        let recall = AnswerLines::new(&parsed.answer.items, cuts)
            .against(&truth)
            .recall;
        (parsed.answer, recall, exact_bytes)
    };
    let (answer, recall, exact) = trial(ordered);
    let shuffled = trial([ordered[2], ordered[1], ordered[0], ordered[3]]);
    assert_eq!(shuffled.1, recall);
    assert_eq!(
        recall,
        CutRecall {
            at_2000: 0.25,
            at_8000: 0.5
        }
    );
    assert!(exact && shuffled.2);
    assert_eq!(answer, shuffled.0);
    assert_eq!(
        answer.items.iter().map(site).collect::<Vec<_>>(),
        [
            ("foo/bar.rs", 1),
            ("foo/bar.rs", 3),
            ("foo.rs", 2),
            ("foo.rs", 4)
        ]
    );
}

#[test]
fn clash_cuts_measure_frozen_definitions_and_calls() {
    let mut truth = clash(ClashSplit::Exact);
    let answer = answer(vec![item("a", 1, 1), item("a", 4, 2), item("b", 9, 1)]);
    let Retrieval::Clash { sites: seen, .. } = scores(Arm::Rg, &truth, &answer) else {
        panic!("clash result required")
    };
    assert_eq!(
        (
            seen.full.line_recall,
            seen.recall.at_2000,
            seen.recall.at_8000
        ),
        (2. / 5., 1. / 5., 2. / 5.)
    );
    if let Truth::Clash { sites, .. } = &mut truth {
        *sites = Some(BTreeSet::from([
            ("a".into(), 1),
            ("a".into(), 4),
            ("b".into(), 9),
        ]));
    }
    let Retrieval::Clash { sites: held, .. } = scores(Arm::Rg, &truth, &answer) else {
        panic!("clash result required")
    };
    assert_eq!((held.full.line_recall, held.recall.at_2000), (1., 2. / 3.));
}

fn frozen_holder(name: &str) -> tasks::Holder {
    tasks::Holder::Span(HolderSpan {
        name: name.into(),
        line: 1,
        first_line: 1,
        end_line: 6,
    })
}

fn module() -> tasks::Holder {
    tasks::Holder::Module(tasks::Module::Module)
}

fn held(line: u32, holder: Holder) -> Item {
    Item {
        holder: Some(holder),
        ..item("a.rs", line, 1)
    }
}

#[test]
fn holder_requires_an_explicit_correct_claim_at_the_frozen_site() {
    let truth = BTreeMap::from([
        (("a.rs".into(), 2), module()),
        (("a.rs".into(), 3), frozen_holder("owner")),
        (("a.rs".into(), 4), module()),
        (("a.rs".into(), 5), frozen_holder("owner")),
        (("a.rs".into(), 6), module()),
    ]);
    let answer = answer(vec![
        held(2, Holder::Module),
        held(3, Holder::Name("owner".into())),
        held(4, Holder::Name("module".into())),
        held(5, Holder::Name("other".into())),
        item("a.rs", 6, 1),
    ]);
    assert_eq!(
        holders(Arm::Skim, &truth, &answer, |_, _| false),
        HolderScore::Measured {
            right: 2,
            n: 5,
            ambiguous_top_label: 0
        }
    );
    assert_eq!(
        holders(Arm::Rg, &truth, &answer, |_, _| false),
        HolderScore::Unavailable
    );
    assert_eq!(
        holders(Arm::Probe, &truth, &answer, |_, _| false),
        HolderScore::Unavailable
    );
}

#[test]
fn holder_without_frozen_truth_has_no_denominator() {
    assert_eq!(
        holders(Arm::Skim, &BTreeMap::new(), &answer(vec![]), |_, _| true),
        HolderScore::NoTruth
    );
}

#[test]
fn a_frozen_top_holder_is_counted_apart_even_when_the_site_is_missing() {
    let truth = BTreeMap::from([(("a.rs".into(), 2), frozen_holder("top"))]);
    let excluded =
        crate::rivals::parse::holder_exclusions(&truth, |_| Some("fn other() {}")).unwrap();
    let result = holders(Arm::Skim, &truth, &answer(vec![]), |path, line| {
        excluded.reason(path, line).is_some()
    });
    assert_eq!(
        result,
        HolderScore::Measured {
            right: 0,
            n: 0,
            ambiguous_top_label: 1
        }
    );
}

#[test]
fn an_oracle_top_in_the_file_excludes_only_that_files_rows() {
    let truth = BTreeMap::from([
        (("a.rs".into(), 2), module()),
        (("b.rs".into(), 2), module()),
    ]);
    let excluded = crate::rivals::parse::holder_exclusions(&truth, |path| {
        Some(if path == "a.rs" {
            "fn top() {}"
        } else {
            "fn other() {}"
        })
    })
    .unwrap();
    let answer = answer(vec![
        held(2, Holder::Module),
        Item {
            path: "b.rs".into(),
            ..held(2, Holder::Name("wrong".into()))
        },
    ]);
    assert_eq!(
        holders(Arm::Skim, &truth, &answer, |path, line| excluded
            .reason(path, line)
            .is_some()),
        HolderScore::Measured {
            right: 0,
            n: 1,
            ambiguous_top_label: 1
        }
    );
}

#[test]
fn token_cuts_keep_exact_boundaries_and_do_not_count_past_the_crossing() {
    let mut seen = Vec::new();
    let cuts = super::super::tokens::prefix_with("a\nb\nc\nd\ne\n", |line| {
        seen.push(line);
        match line {
            "a\n" => 2000,
            "b\n" => 1,
            "c\n" => 5999,
            _ => 1,
        }
    });
    assert_eq!(
        cuts,
        Cuts {
            at_2000: 1,
            at_8000: 3
        }
    );
    assert_eq!(seen, ["a\n", "b\n", "c\n", "d\n"]);
}

#[test]
fn overlong_first_line_ends_the_prefix_and_tail_without_newline_counts() {
    use super::super::tokens::prefix_with;
    assert_eq!(
        prefix_with("first\nsecond", |s| if s.ends_with('\n') {
            8001
        } else {
            1
        }),
        Cuts::default()
    );
    assert_eq!(
        prefix_with("tail", |s| if s == "tail" { 1 } else { 9000 }),
        Cuts {
            at_2000: 1,
            at_8000: 1
        }
    );
}

#[test]
fn token_measurement_uses_cl100k_and_keeps_stderr_out_of_stdout() {
    use super::super::tokens::{BudgetInput::Physical, measure};
    let totals = measure(Physical(b"<|endoftext|>\n"), b"<|endoftext|>").unwrap();
    assert_eq!(
        totals.stdout,
        Cuts {
            at_2000: 1,
            at_8000: 1
        }
    );
    assert_eq!(totals.stderr_tokens, 1);
    assert!(measure(Physical(b"\xff"), b"").is_err());
    let stdout = "<|endoftext|>\n".repeat(1001);
    assert_eq!(
        measure(Physical(stdout.as_bytes()), b"\xff")
            .unwrap()
            .stdout,
        Cuts {
            at_2000: 1000,
            at_8000: 1001
        }
    );
}

#[test]
fn counter_version_matches_the_registry_pin() {
    let lock: toml::Value = toml::from_str(include_str!("../../../../Cargo.lock")).unwrap();
    let pin = lock["package"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["name"].as_str() == Some("tiktoken-rs"))
        .unwrap();
    assert_eq!(
        pin["version"].as_str(),
        Some(super::super::tokens::CRATE_VERSION)
    );
}
