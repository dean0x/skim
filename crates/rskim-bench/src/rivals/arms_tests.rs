#![allow(clippy::unwrap_used)]

use super::*;

#[test]
fn verified_skim_records_the_copy_identity_and_builds_its_command() {
    use crate::rivals::sandbox::RivalSandbox;
    use std::os::unix::fs::PermissionsExt;

    let sandbox = RivalSandbox::new().unwrap();
    let source = sandbox.root().join("source-skim");
    let body = b"#!/bin/sh\nprintf 'skim 3.4.0 (abc123)\\n'\n";
    std::fs::write(&source, body).unwrap();
    let skim = VerifiedSkim::verify(&source, &sandbox, sandbox.root()).unwrap();
    assert_eq!(skim.sha256(), hex_sha256(body));
    assert_eq!(skim.version(), "skim 3.4.0 (abc123)");
    let invocation = Invocation::new(Arm::Skim, Class::Lookup, Language::Rust, "find_me").unwrap();
    let cmd = invocation
        .command(VerifiedArm::Skim(&skim), sandbox.root())
        .unwrap();
    let copy = Path::new(cmd.get_program());
    assert_ne!(copy, source);
    assert!(copy.starts_with(sandbox.root()));
    assert_eq!(copy.metadata().unwrap().permissions().mode() & 0o777, 0o500);
    assert!(cmd.get_args().any(|arg| arg == "--def"));
}

#[test]
fn skim_notes_state_the_exclusion_reason() {
    assert!(
        Arm::Skim
            .notes()
            .iter()
            .any(|note| note.contains("ambiguous top label"))
    );
}

#[test]
fn all_templates_match_the_frozen_allow_list() {
    let forbidden = [
        "pre",
        "pre-glob",
        "search-zip",
        "z",
        "follow",
        "L",
        "update-all",
        "U",
        "interactive",
        "i",
        "custom-languages",
        "rewrite",
    ];
    let mut built = 0;
    for arm in Arm::ALL {
        for class in Class::ALL {
            for lang in Language::ALL {
                let invocation = Invocation::new(arm, class, lang, "find_me");
                let supported =
                    !(arm == Arm::Fff && matches!(class, Class::Clash | Class::NoAnswer));
                assert_eq!(arm.supports(class), supported);
                if !supported {
                    assert_eq!(
                        invocation.err().unwrap().to_string(),
                        "unsupported arm class"
                    );
                    continue;
                }
                let invocation = invocation.unwrap();
                assert_eq!(invocation.stdin().is_some(), arm == Arm::Fff);
                let argv = invocation.argv(Path::new("/clone"), Path::new("/sandbox/config"));
                let args = argv.iter().map(|a| a.to_str().unwrap()).collect::<Vec<_>>();
                let expected = match (arm, class) {
                    (Arm::Rg, _) => {
                        "rg --no-config --sort=path --threads=1 --json --hidden --glob !.git --word-regexp --fixed-strings -- find_me ."
                    }
                    (Arm::AstGrep, Class::Lookup) => {
                        "ast-grep scan -c /sandbox/config --threads 1 --json=stream --inline-rules=RULE -- ."
                    }
                    (Arm::AstGrep, _) => {
                        "ast-grep run -c /sandbox/config --threads 1 --json=stream --lang LANG --pattern=find_me -- ."
                    }
                    (Arm::Probe, Class::Lookup) => {
                        "probe search --exclude-filenames --exact --reranker=bm25 --allow-tests --no-merge --format=plain -- find_me ."
                    }
                    (Arm::Probe, Class::Clash) => {
                        "probe grep --line-number --color=never -- \\bfind_me\\b ."
                    }
                    (Arm::Probe, _) => {
                        "probe search --exclude-filenames --exact --reranker=bm25 --allow-tests --no-merge --format=outline -- find_me ."
                    }
                    (Arm::Skim, Class::Lookup) => "skim search --root /clone --def -- find_me",
                    (Arm::Skim, _) => "skim search --root /clone -- find_me",
                    (Arm::Fff, _) => "fff --no-update-check --no-watch",
                };
                let expected: Vec<_> = expected.split_ascii_whitespace().collect();
                assert_eq!(args.len() + 1, expected.len());
                assert_eq!(arm.name(), expected[0]);
                for (arg, want) in args.into_iter().zip(&expected[1..]) {
                    if *want == "--inline-rules=RULE" {
                        assert!(arg.starts_with("--inline-rules="));
                    } else if *want == "LANG" {
                        assert_eq!(arg, lang.name());
                    } else {
                        assert_eq!(arg, *want);
                    }
                    let flag = arg.split('=').next().unwrap().trim_start_matches('-');
                    assert!(!forbidden.contains(&flag), "{flag}");
                }
                built += 1;
            }
        }
    }
    assert_eq!(built, 54);
}

#[test]
fn query_rejects_option_prefix() {
    rejects("--pre");
}
#[test]
fn query_rejects_nul() {
    rejects("foo\0bar");
}
#[test]
fn query_rejects_newline() {
    rejects("foo\nbar");
}
#[test]
fn query_rejects_excess_bytes() {
    rejects(&"a".repeat(129));
}
#[test]
fn query_accepts_exact_bound() {
    assert!(Invocation::new(Arm::Skim, Class::Clash, Language::Rust, &"_".repeat(128)).is_ok());
}

fn rejects(query: &str) {
    assert!(Invocation::new(Arm::Rg, Class::Lookup, Language::Rust, query).is_err());
}

#[test]
fn lookup_rule_has_the_transcript_kinds_and_anchored_name() {
    for (lang, kinds) in [
        (
            Language::Rust,
            "function_item function_signature_item struct_item enum_item union_item trait_item type_item const_item static_item mod_item macro_definition enum_variant field_declaration",
        ),
        (Language::Python, "function_definition class_definition"),
        (
            Language::TypeScript,
            "function_declaration generator_function_declaration function_signature class_declaration abstract_class_declaration interface_declaration type_alias_declaration enum_declaration method_definition",
        ),
    ] {
        let rule = lookup_rule(lang, "find_me");
        let rule: serde_json::Value = serde_json::from_str(&rule).unwrap();
        assert_eq!(rule["severity"], "warning");
        assert_eq!(rule["language"], lang.name());
        let all = rule["rule"]["all"].as_array().unwrap();
        assert_eq!(
            all[1]["has"],
            serde_json::json!({"field":"name", "regex":"^find_me$"})
        );
        let mut expected: Vec<_> = kinds
            .split_ascii_whitespace()
            .map(|kind| serde_json::json!({"kind":kind}))
            .collect();
        if lang == Language::TypeScript {
            expected.push(serde_json::json!({
                "all": [
                    {"kind": "variable_declarator"},
                    {"any": [
                        {"not": {"inside": {"kind": "statement_block", "stopBy": "end"}}},
                        {"has": {"field": "value", "any": [
                            {"kind": "arrow_function"},
                            {"kind": "function_expression"},
                            {"kind": "generator_function"}
                        ]}}
                    ]}
                ]
            }));
        }
        assert_eq!(all[0]["any"].as_array().unwrap(), &expected);
    }
}

#[test]
fn template_hash_is_independent_of_query_but_covers_the_rule() {
    let lookup = |lang, query| {
        Invocation::new(Arm::AstGrep, Class::Lookup, lang, query)
            .unwrap()
            .template_sha256()
    };
    let rust = lookup(Language::Rust, "first");
    assert_eq!(rust.len(), 64);
    assert_eq!(rust, lookup(Language::Rust, "second"));
    assert_ne!(rust, lookup(Language::Python, "first"));
    assert_ne!(
        rust,
        Invocation::new(Arm::AstGrep, Class::Multi, Language::Rust, "first")
            .unwrap()
            .template_sha256()
    );
}

#[test]
fn probe_notes_keep_the_approved_rules() {
    assert_eq!(
        Arm::Probe.notes(),
        &[
            "Keep native order for probe search. Sort probe grep in rg path order.",
            "Strip only the canonical clone root plus / from absolute paths. Reject other absolute paths, parent components, and paths outside the universe.",
            "Use the arm environment plus only PROBE_SKIP_PROJECT_CONFIG=1.",
            "Probe follows links. A result outside the text universe makes the trial an arm error.",
            "Probe grep uses sorted records for budget prefixes. Each record retains its original bytes. Probe search uses physical stdout prefixes.",
        ]
    );
}

#[test]
fn fff_is_last_in_the_arm_list() {
    assert_eq!(Arm::ALL.last().map(|arm| arm.name()), Some("fff"));
}

#[test]
fn fff_request_and_template_cover_the_exact_wire_bytes() {
    let handshake = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"rivals","version":"1"}}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
        "\n",
    );
    for (class, options) in [
        (Class::Lookup, r#""definitions_only":true"#),
        (Class::Multi, r#""maxResults":200"#),
    ] {
        let expected = |query| {
            format!(
                r#"{handshake}{{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{{"name":"grep","arguments":{{"query":"{query}","mode":"literal","context":0,{options}}}}}}}"#,
            ) + "\n"
        };
        let invocation = Invocation::new(Arm::Fff, class, Language::Rust, "find_me").unwrap();
        assert_eq!(
            invocation.stdin().unwrap(),
            expected("find_me").into_bytes()
        );
        let template = format!(
            "fff\0--no-update-check\0--no-watch\0{}",
            expected("RIVALS_NAME")
        );
        assert_eq!(
            invocation.template_sha256(),
            hex_sha256(template.as_bytes())
        );
    }
}

#[test]
fn fff_notes_state_the_report_limits() {
    for phrase in [
        "INFO only",
        "frecency",
        "zero-hit",
        "substring",
        "one page",
        "at most 30 lines for lookup",
        "result text",
        "scratch HOME",
        "not supported",
    ] {
        assert!(
            Arm::Fff.notes().iter().any(|note| note.contains(phrase)),
            "{phrase}"
        );
    }
    assert!(Arm::Fff.order().contains("frecency"));
}

#[test]
fn capabilities_are_static() {
    let actual = Arm::ALL.map(|arm| arm.capabilities());
    assert_eq!(
        actual,
        [
            Capabilities {
                span: true,
                holder: true,
                assignment: true
            },
            Capabilities::default(),
            Capabilities {
                span: true,
                ..Capabilities::default()
            },
            Capabilities {
                span: true,
                ..Capabilities::default()
            },
            Capabilities::default(),
        ]
    );
}
