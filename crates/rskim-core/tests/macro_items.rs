//! Contract tests for opt-in Rust macro item parses.

#![allow(clippy::unwrap_used)] // Test fixtures must parse.

use rskim_core::{
    AstWalkConfig, DeclScan, Language, MacroItemParse, Parser, declarations, parse_macro_items,
};

fn parse(source: &str) -> MacroItemParse {
    parse_macro_items(&mut Parser::new(Language::Rust).unwrap(), source).unwrap()
}

fn scan(parsed: &MacroItemParse, source: &str) -> DeclScan {
    declarations(&parsed.tree, source, Language::Rust)
}

fn unread<'a>(parsed: &MacroItemParse, source: &'a str) -> Vec<&'a str> {
    parsed
        .not_read
        .iter()
        .map(|range| &source[range.clone()])
        .collect()
}

#[test]
fn item_names_and_rows_point_to_the_original_source() {
    let source = "cfg_rt! {\nfn run() {}\nconst C: u8 = 0;\nstatic S: u8 = 0;\nstruct Task;\nimpl Task { fn poll() {} }\n}";
    let parsed = parse(source);
    let scan = scan(&parsed, source);
    let items: Vec<_> = scan
        .decls
        .iter()
        .map(|d| {
            assert_eq!(&source[d.name_bytes.clone()], d.name);
            (
                d.name.as_str(),
                d.kind,
                d.first_row,
                d.last_row,
                d.container.as_deref(),
            )
        })
        .collect();

    assert_eq!(
        items,
        [
            ("run", "function_item", 1, 1, None),
            ("C", "const_item", 2, 2, None),
            ("S", "static_item", 3, 3, None),
            ("Task", "struct_item", 4, 4, None),
            ("poll", "function_item", 5, 5, Some("Task")),
        ]
    );
    assert_eq!(parsed.calls[0].name, "cfg_rt");
    assert_eq!(parsed.calls[0].byte_range, 0..source.len());
}

#[test]
fn members_keep_their_impl_trait_and_module_containers() {
    let source = "impl Task { cfg_rt! { fn poll(&self) {} } }\n\
                  trait Ready { cfg_rt! { fn ready(&self); } }\n\
                  mod local { cfg_not_wasi! { fn inner() {} } }";
    let parsed = parse(source);
    let scan = scan(&parsed, source);
    let members: Vec<_> = scan
        .decls
        .iter()
        .filter_map(|d| Some((d.name.as_str(), d.kind, d.container.as_deref()?)))
        .collect();

    assert_eq!(
        members,
        [
            ("poll", "function_item", "Task"),
            ("ready", "function_signature_item", "Ready"),
            ("inner", "function_item", "local"),
        ]
    );
}

#[test]
fn second_level_is_read_and_third_level_is_reported() {
    let source =
        "outer! { fn first() {}\n tools::inner! { fn second() {}\n third! { fn hidden() {} } } }";
    let parsed = parse(source);
    let scan = scan(&parsed, source);
    let names: Vec<_> = scan.decls.iter().map(|d| d.name.as_str()).collect();
    let calls: Vec<_> = parsed
        .calls
        .iter()
        .map(|call| &source[call.name_bytes.clone()])
        .collect();

    assert_eq!(names, ["first", "second"]);
    assert_eq!(calls, ["outer", "inner"]);
    assert_eq!(&source[parsed.calls[1].path_tokens[0].clone()], "tools");
    assert_eq!(unread(&parsed, source), ["third! { fn hidden() {} }"]);
}

#[test]
fn macro_specific_syntax_stays_unread() {
    let blocks = [
        "bitflags! { struct Flags: u32 { const A = 1; } }",
        "lazy_static! { static ref VALUE: u8 = 1; }",
        "proptest! { #[test] fn prop(value in 0..10u8) {} }",
        "cfg_if! { if #[cfg(unix)] { fn unix_only() {} } }",
    ];
    let source = blocks.join("\n");
    let parsed = parse(&source);

    assert_eq!(unread(&parsed, &source), blocks);
    assert!(scan(&parsed, &source).decls.is_empty());
}

#[test]
fn body_calls_doc_text_strings_and_nonbrace_calls_are_not_items() {
    let source = r#"
        /// cfg_rt! { fn in_doc() {} }
        fn outer() {
            json! { fn in_json() {} };
            select! { fn in_select() {} };
            vec! { fn in_vec() {} };
            quote! { fn in_quote() {} };
            let text = "cfg_rt! { fn in_text() {} }";
        }
        round!(fn in_round() {});
        square![fn in_square() {}];
    "#;
    let parsed = parse(source);
    let scan = scan(&parsed, source);
    let names: Vec<_> = scan.decls.iter().map(|d| d.name.as_str()).collect();

    assert_eq!(names, ["outer"]);
    assert!(parsed.calls.is_empty());
    assert!(parsed.not_read.is_empty());
    assert_eq!(parsed.extra_bytes, 0);
}

#[test]
fn clean_statement_slices_are_not_used_as_items() {
    let blocks = [
        "statements! { let x = 1; x + 2; }",
        "mixed! { fn hidden() {} let x = 1; }",
        "only_calls! { another! { fn hidden() {} } }",
    ];
    let source = blocks.join("\n");
    let parsed = parse(&source);

    assert!(scan(&parsed, &source).decls.is_empty());
    assert_eq!(unread(&parsed, &source), blocks);
}

#[test]
fn unicode_path_and_crlf_keep_original_positions() {
    let source = "crate::café::\r\n ouvrir! /* keep */ {\r\n  fn révélé() {}\r\n}\r\n";
    let parsed = parse(source);
    let scan = scan(&parsed, source);
    assert_eq!(scan.decls.len(), 1);
    let decl = &scan.decls[0];
    let call = &parsed.calls[0];
    let qualifiers: Vec<_> = call
        .path_tokens
        .iter()
        .map(|r| &source[r.clone()])
        .collect();

    assert_eq!(&source[decl.name_bytes.clone()], "révélé");
    assert_eq!(decl.first_row, 2);
    assert_eq!(decl.last_row, 2);
    assert_eq!(call.name, "ouvrir");
    assert_eq!(qualifiers, ["crate", "café"]);
    assert_eq!(parsed.tree.root_node().end_byte(), source.len());
    assert_eq!(parsed.tree.root_node().end_position().row, 4);
    let comment = parsed.tree.root_node().named_child(0).unwrap();
    assert_eq!(&source[comment.byte_range()], "/* keep */");
}

#[test]
fn file_limit_includes_exactly_one_mebibyte() {
    const EDGE: usize = 1024 * 1024;
    let block = "thread_local! { static ACTIVE: u8 = 0; }";
    let mut source = format!("{block}\n");
    source.push_str(&" ".repeat(EDGE - source.len()));
    let at_limit = parse(&source);

    assert_eq!(scan(&at_limit, &source).decls[0].name, "ACTIVE");
    source.push(' ');
    let over_limit = parse(&source);
    assert!(scan(&over_limit, &source).decls.is_empty());
    assert_eq!(unread(&over_limit, &source), [block]);
    assert_eq!(over_limit.extra_bytes, 0);
}

#[test]
fn failed_slice_parses_count_without_crowding_out_a_later_item() {
    let bad_body = " nonsense => tokens ";
    let good_body = " fn kept() {} ";
    let count = 64;
    let bad_block = format!("bad! {{{bad_body}}}\n");
    let source = format!("{}good! {{{good_body}}}", bad_block.repeat(count));
    let parsed = parse(&source);

    assert_eq!(scan(&parsed, &source).decls[0].name, "kept");
    assert_eq!(parsed.not_read.len(), count);
    assert_eq!(
        parsed.extra_bytes,
        source.len() + good_body.len() + count * bad_body.len()
    );
    assert!(parsed.extra_bytes <= 3 * source.len());
}

#[test]
fn an_old_syntax_error_does_not_block_a_repair() {
    let source = "const BROKEN: u8 = ;\ncfg_rt! { fn repaired() {} }";
    let parsed = parse(source);

    assert!(parsed.tree.root_node().has_error());
    assert!(
        scan(&parsed, source)
            .decls
            .iter()
            .any(|d| d.name == "repaired")
    );
}

#[test]
fn a_new_syntax_error_beside_an_old_one_keeps_the_first_tree() {
    let body = " const ADDED: u8 = 1; ";
    let source = format!("const OLD: u8 = ;\nextern\nwrap! {{{body}}}\n");
    let mut parser = Parser::new(Language::Rust).unwrap();
    let first = parser.parse(&source).unwrap();
    let parsed = parse(&source);

    // The stray `extern` merges with the exposed `const` in the copy.
    assert_eq!(parsed.extra_bytes, source.len() + body.len());
    assert_eq!(
        parsed.tree.root_node().to_sexp(),
        first.root_node().to_sexp()
    );
    assert!(parsed.calls.is_empty());
    assert_eq!(unread(&parsed, &source), [format!("wrap! {{{body}}}")]);
}

#[test]
fn a_cut_walk_of_the_copy_keeps_the_first_tree() {
    let nesting = (AstWalkConfig::DEFAULT_MAX_DEPTH / 4) as usize;
    let block = format!(
        "wrap! {{ const DEEP: u16 = {}0; }}",
        "1+".repeat(2 * nesting)
    );
    let source = format!(
        "{}{block}{}",
        "mod m {".repeat(nesting),
        "}".repeat(nesting)
    );
    let mut parser = Parser::new(Language::Rust).unwrap();
    let first = parser.parse(&source).unwrap();
    let parsed = parse(&source);

    assert!(parsed.extra_bytes > source.len(), "the copy must be parsed");
    assert!(
        parsed.tree.root_node().to_sexp() == first.root_node().to_sexp(),
        "a cut walk must not replace the first tree"
    );
    assert_eq!(unread(&parsed, &source), [block]);
}

#[test]
fn a_stopped_body_is_reported_and_the_next_block_is_read() {
    let numbers: String = (0..20_000).map(|i| format!("0x{i:02x}, ")).collect();
    let table = format!("table! {{ {numbers} }}");
    let source = format!("{table}\ngood! {{ fn kept() {{}} }}\n");
    let parsed = parse(&source);

    assert_eq!(unread(&parsed, &source), [table]);
    assert_eq!(scan(&parsed, &source).decls[0].name, "kept");
}

#[test]
fn a_parser_gives_a_full_parse_after_a_stop() {
    let numbers: String = (0..2_000).map(|i| format!("{i}, ")).collect();
    let table = format!("table! {{ {numbers} }}");
    let next = "struct Next;\ngood! { fn after() {} }\n";
    let mut parser = Parser::new(Language::Rust).unwrap();
    parse_macro_items(&mut parser, &table).unwrap();

    let parsed = parse_macro_items(&mut parser, next).unwrap();

    assert_eq!(
        parsed.tree.root_node().to_sexp(),
        parse(next).tree.root_node().to_sexp()
    );
    assert_eq!(scan(&parsed, next).decls.len(), 2);
}

#[test]
fn a_large_clean_body_is_read() {
    let note = "x".repeat(220);
    let items: String = (0..2_000)
        .map(|i| format!("/// {note}\npub fn item{i}(a: u8) -> u8 {{ a.wrapping_add(1) }}\n"))
        .collect();
    let source = format!("wrap! {{\n{items}}}\n");
    assert!(source.len() > 500 * 1024);
    let parsed = parse(&source);

    assert!(parsed.not_read.is_empty());
    assert_eq!(scan(&parsed, &source).decls.len(), 2_000);
}
