use super::*;

fn parse(args: &[&str]) -> Result<(), UsageError> {
    let args = args.iter().map(|arg| (*arg).into()).collect::<Vec<_>>();
    parse_flags(&args).map(|_| ())
}

#[test]
fn callers_defaults_to_one_hop_and_a_page_of_one_hundred() {
    let args = ["callers".into(), "seed".into()];
    let Action::Callers(flags) = parse_flags(&args).unwrap() else {
        panic!("expected a callers query");
    };
    assert_eq!(flags.name, "seed");
    assert_eq!((flags.depth, flags.limit, flags.offset), (1, 100, 0));
    assert_eq!(flags.root, None);
    assert!(!flags.json);
}

#[test]
fn callers_accepts_the_inclusive_bounds_with_root_and_json() {
    let name = "é".repeat(128);
    let args = [
        "callers".into(),
        name.clone(),
        "--depth=3".into(),
        "--limit".into(),
        MAX_LIMIT.to_string(),
        "--offset".into(),
        u32::MAX.to_string(),
        "--root".into(),
        "code".into(),
        "--json".into(),
    ];
    let Action::Callers(flags) = parse_flags(&args).unwrap() else {
        panic!("expected a callers query");
    };
    assert_eq!(flags.name, name);
    assert_eq!(
        (flags.depth, flags.limit, flags.offset),
        (3, MAX_LIMIT, u32::MAX)
    );
    assert_eq!(flags.root, Some(Path::new("code")));
    assert!(flags.json);
    assert!(
        parse(&[
            "callers", "seed", "--depth", "1", "--limit", "1", "--offset", "0"
        ])
        .is_ok()
    );
}

#[test]
fn callers_rejects_numbers_outside_the_bounds_without_clamping() {
    let over_limit = (MAX_LIMIT + 1).to_string();
    for (flag, value) in [
        ("--depth", "0"),
        ("--depth", "4"),
        ("--limit", "0"),
        ("--limit", &over_limit),
        ("--offset", "4294967296"),
        ("--offset", "-1"),
    ] {
        let error = parse(&["callers", "seed", flag, value, "--json"]).unwrap_err();
        assert!(
            error
                .message()
                .starts_with(&format!("{flag} needs a whole number")),
            "{error:?}"
        );
    }
}

#[test]
fn callers_rejects_invalid_or_excess_names() {
    let too_long = "é".repeat(129);
    let cases: &[&[&str]] = &[
        &["callers"],
        &["callers", "seed", "extra"],
        &["callers", ""],
        &["callers", "two words"],
        &["callers", &too_long],
        &["callers", "-seed"],
    ];
    for args in cases {
        assert!(parse(args).is_err(), "accepted {args:?}");
    }
}

#[test]
fn callers_explains_how_to_query_a_macro_name() {
    let error = parse(&["callers", "m!"]).unwrap_err();
    assert!(error.message().contains("drop the !"));
    assert!(error.message().contains("namespace macro"));
}

#[test]
fn graph_rejects_unknown_operations_and_flags() {
    let cases: &[&[&str]] = &[
        &["other"],
        &["callers", "seed", "--def"],
        &["callers", "seed", "--unknown"],
        &["callers", "seed", "--json=true"],
        &["callers", "seed", "--root"],
        &["callers", "seed", "--root", ""],
        &["callers", "seed", "--root", "--"],
        &["callers", "seed", "--root", "--json"],
        &["callers", "seed", "--depth"],
    ];
    for args in cases {
        assert!(parse(args).is_err(), "accepted {args:?}");
    }
}

#[test]
fn path_accepts_two_bounded_names_and_shared_flags() {
    let name = "é".repeat(128);
    let args = ["path", "--json", "--root=code", "--", &name, "B"].map(String::from);
    let Action::Path(flags) = parse_flags(&args).unwrap() else {
        panic!("expected a path query");
    };
    assert_eq!((flags.from, flags.to), (name.as_str(), "B"));
    assert_eq!(flags.root, Some(Path::new("code")));
    assert!(flags.json);
    assert!(parse(&["path", "A", "--root", "code", "B", "--json"]).is_ok());
}

#[test]
fn path_refuses_callers_only_flags_even_without_values() {
    for (flag, token) in [
        ("--depth", "--depth"),
        ("--limit", "--limit=2"),
        ("--offset", "--offset=0"),
    ] {
        let error = parse(&["path", "A", "B", token, "--json"]).unwrap_err();
        assert_eq!(error.message(), format!("{flag} does not apply to path"));
    }
}

#[test]
fn path_rejects_missing_extra_or_invalid_names() {
    let long = "é".repeat(129);
    for (args, expected) in [
        (&["path"][..], "path needs two names: A B"),
        (&["path", "A"][..], "path needs two names: A B"),
        (&["path", "A", "B", "C"][..], "path takes two names: A B"),
        (&["path", "A.B", "B"][..], "NAME must be a bare identifier"),
        (&["path", "A", &long][..], "NAME must be a bare identifier"),
        (&["path", "A", "B!"][..], "drop the !"),
        (
            &["path", "A", "--", "--json"][..],
            "NAME must be a bare identifier",
        ),
    ] {
        let error = parse(args).unwrap_err();
        assert!(error.message().starts_with(expected), "{args:?}: {error:?}");
    }
}

#[test]
fn path_to_the_same_name_points_to_callers() {
    let error = parse(&["path", "same", "same"]).unwrap_err();
    assert!(
        error
            .message()
            .contains("skim graph callers same --depth 3")
    );
}

#[test]
fn path_hint_quotes_a_name_that_the_shell_can_expand() {
    let error = parse(&["path", "$same", "$same"]).unwrap_err();
    assert!(
        error
            .message()
            .contains("skim graph callers '$same' --depth 3")
    );
}

#[test]
fn separator_ends_flags() {
    assert!(parse(&["callers", "--depth", "2", "--", "seed"]).is_ok());
    for token in ["-seed", "--help", "--json"] {
        let args = ["callers".into(), "--".into(), token.into()];
        assert!(parse_flags(&args).is_err());
        assert!(!crate::cmd::search::args::wants_json(&args));
    }
}

#[test]
fn empty_args_and_help_flags_request_help() {
    let cases: &[&[&str]] = &[&[], &["-h"], &["--help"], &["callers", "--help"]];
    for args in cases {
        let args = args.iter().map(|arg| (*arg).into()).collect::<Vec<_>>();
        assert!(matches!(parse_flags(&args), Ok(Action::Help)));
    }
}

#[test]
fn help_states_both_operations_and_the_exact_complete_rule() {
    let help = help_text();
    for text in [
        "callers NAME",
        "path A B",
        "Ties go to the first sequence of (path, line) pairs from A. Skim counts up to 32 shortest chains in total.",
        "--depth N",
        "--limit N",
        "--offset N",
        "--json",
        "--root DIR",
        "name_only",
        "tracked hidden",
        "secret-bearing",
        "subtree only",
        "object creation",
        "Skim skips qualified C++ calls such as ns::f() and template calls such as f<int>().",
        "Skim also skips scoped Java constructors such as new a.B() and C# generic calls such as F<int>().",
        "These forms are outside complete.",
        "In Rust, callers, impact and path also read a plain item in a brace macro block",
        "Skim expands no macro.",
        "last stdout line",
        "141",
        COMPLETE_RULE,
    ] {
        assert!(help.contains(text), "help did not state {text:?}");
    }
}

#[test]
fn graph_docs_keep_the_exact_complete_rule() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for path in ["docs/graph.md", ".devflow/features/cmd-graph/KNOWLEDGE.md"] {
        let doc = std::fs::read_to_string(root.join(path))
            .unwrap_or_else(|err| panic!("cannot read {path}: {err}"));
        let text = doc.lines().collect::<Vec<_>>().join(" ");
        assert!(text.contains(COMPLETE_RULE), "{path} changed COMPLETE_RULE");
        assert!(
            text.contains(IMPACT_PATH_RULE),
            "{path} changed IMPACT_PATH_RULE"
        );
        assert!(
            text.contains(CYCLES_COMPLETE_RULE),
            "{path} changed CYCLES_COMPLETE_RULE"
        );
    }
}

#[test]
fn impact_help_states_its_name_and_walk_limits() {
    let help = help_text();
    for text in [
        "skim graph impact NAME|PATH [--depth N] [--limit N] [--offset N] [--json] [--root DIR]",
        "PATH is UTF-8 text relative to the graph root.",
        "Use ./ to force PATH.",
        "Use -- before a PATH that starts with a dash.",
        "Barrel re-exports, anonymous default exports and members are not seeds.",
        "Run impact NAME for a member.",
        "PATH impact does not list the files that import PATH.",
        IMPACT_PATH_RULE,
        "skim graph impact target --depth 2",
        "Two symbols with the same name both count.",
        "Only callable holders start the next hop.",
        "self, this, crate and predefined types",
        "Test marks use only file paths.",
        "An overlap candidate cap in the re-read also counts as a match.",
        "Skim includes tracked hidden and secret-bearing files. Their lines can print.",
    ] {
        assert!(help.contains(text), "missing {text:?}");
    }
}

#[test]
fn impact_uses_callers_page_bounds_and_checks_name_class_first() {
    for depth in ["1", "2", "3"] {
        assert!(
            parse(&[
                "impact",
                "target",
                "--depth",
                depth,
                "--limit=1000000",
                "--offset=4294967295",
                "--json"
            ])
            .is_ok()
        );
    }
    for flag in [
        "--depth=0",
        "--depth=4",
        "--limit=0",
        "--limit=1000001",
        "--offset=4294967296",
    ] {
        let err = parse(&["impact", "target", flag]).unwrap_err();
        assert!(err.message().contains(flag.split_once('=').unwrap().0));
    }
    let at = "é".repeat(128);
    let over = format!("{at}x");
    assert!(parse(&["impact", &at]).is_ok());
    assert_eq!(
        parse(&["impact", &over]).unwrap_err().message(),
        "NAME exceeds the 256-byte limit"
    );
    assert!(parse(&["impact", &format!("./{over}")]).is_ok());
}

#[test]
fn impact_classifies_paths_before_checking_name_length_and_requires_a_separator_for_dashes() {
    let long_path = format!("src/{}.rs", "a".repeat(256));
    for path in ["./target", "src/lib.rs", &long_path] {
        let args = ["impact", path].map(String::from);
        assert!(matches!(
            parse_flags(&args),
            Ok(Action::Impact(ImpactFlags { target: Target::Path(arg), .. })) if arg == path
        ));
    }
    let args = ["impact", "--json", "--", "-code.rs"].map(String::from);
    assert!(matches!(
        parse_flags(&args),
        Ok(Action::Impact(ImpactFlags {
            target: Target::Path("-code.rs"),
            json: true,
            ..
        }))
    ));
    assert_eq!(
        parse(&["impact", "-code.rs"]).unwrap_err().message(),
        "unknown flag \"-code.rs\"; run skim graph --help"
    );
}

#[test]
fn cycles_accepts_root_and_json_without_positionals() {
    for (args, root, json) in [
        (&["cycles"][..], None, false),
        (
            &["cycles", "--root", "src", "--json"][..],
            Some(Path::new("src")),
            true,
        ),
        (
            &["cycles", "--root=src", "--"][..],
            Some(Path::new("src")),
            false,
        ),
    ] {
        let args = args.iter().map(|arg| (*arg).into()).collect::<Vec<_>>();
        let Action::Cycles(flags) = parse_flags(&args).unwrap() else {
            panic!("expected a cycles query");
        };
        assert_eq!(flags.root, root);
        assert_eq!(flags.json, json);
    }
}

#[test]
fn cycles_refuses_walk_flags_and_positionals() {
    for flag in ["--depth", "--limit", "--offset"] {
        for token in [flag.to_owned(), format!("{flag}=1")] {
            let error = parse(&["cycles", &token, "--json"]).unwrap_err();
            assert_eq!(error.message(), format!("{flag} does not apply to cycles"));
        }
    }
    for args in [&["cycles", "src"][..], &["cycles", "--", "--json"]] {
        assert_eq!(
            parse(args).unwrap_err().message(),
            "cycles takes no positional arguments"
        );
    }
    assert!(parse(&["cycles", "--unknown"]).is_err());
}

#[test]
fn cycles_help_states_scope_resolver_and_exact_complete_rule() {
    let help = help_text();
    for text in [
        "skim graph cycles [--json] [--root DIR]",
        "cycles prints paths only",
        "subtree only",
        "from pkg import name resolves the module only",
        "require() and dynamic import() give no edge",
        "type_checking",
        "load_time",
        "Other guard forms do not give type_checking",
        CYCLES_COMPLETE_RULE,
        "No call, chain, use or import cycle found",
    ] {
        assert!(help.contains(text), "missing {text:?}");
    }
}

#[test]
fn impact_path_rule_states_each_kind_of_seed_loss() {
    assert_eq!(
        IMPACT_PATH_RULE,
        "For impact PATH, complete is also false when the seed set of PATH is not verified: the seed bound cuts a seed, a seed name above 256 bytes is dropped, the declaration scan of PATH is truncated or has a syntax error, or PATH changes or leaves the universe between the seed read and the graph read."
    );
}
