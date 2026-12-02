#![allow(clippy::unwrap_used)]

use super::*;
use crate::rivals::arms::Language;
use serde_json::json;

const INIT: &str = concat!(
    r#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"fff","version":"0.11.0"}}}"#,
    "\n",
);

fn call(result: serde_json::Value) -> String {
    format!("{}\n", json!({"jsonrpc":"2.0", "id":2, "result":result}))
}

fn response(text: &str) -> String {
    format!(
        "{INIT}{}",
        call(json!({"content":[{"type":"text", "text":text}]}))
    )
}

fn parse(class: Class, exit: Option<i32>, stdout: &str) -> Result<Parsed<'_>> {
    let invocation = Invocation::new(Arm::Fff, class, Language::Rust, "foo").unwrap();
    parse_inner(
        &invocation,
        Path::new("/clone"),
        |path| matches!(path, "z.rs" | "a.rs"),
        exit,
        stdout.as_bytes(),
        b"",
    )
}

#[test]
fn fff_reads_the_single_page_in_native_order() {
    let stdout = response(
        "3/4 matches shown\nz.rs\n 10: foo()\n 12: food()\na.rs\n 2: fn foo() {}\n\ncursor: 1",
    );
    let parsed = parse(Class::Multi, Some(0), &stdout).unwrap();
    assert!(!parsed.answer.empty);
    let sites: Vec<_> = parsed
        .answer
        .items
        .iter()
        .map(|i| (i.path.as_str(), i.line, i.stdout_line))
        .collect();
    assert_eq!(sites, [("z.rs", 10, 3), ("z.rs", 12, 4), ("a.rs", 2, 6)]);
    assert!(
        parsed
            .answer
            .items
            .iter()
            .all(|i| i.span.is_none() && i.holder.is_none() && i.assignment.is_none())
    );
}

#[test]
fn fff_scores_the_fallback_sites_as_the_answer() {
    for notice in [
        "No matching definitions found. Showing other matches:",
        "No exact matches found. Maybe you meant these definitions:",
        "No exact matches or approximate definitions found. Maybe you meant these other matches:",
    ] {
        let stdout = response(&format!("{notice}\na.rs\n 9: fuzzy_foo()"));
        let parsed = parse(Class::Lookup, Some(0), &stdout).unwrap();
        assert_eq!(parsed.answer.items[0].line, 9);
        assert_eq!(parsed.answer.items[0].stdout_line, 3);
        assert!(!parsed.answer.empty);
    }
    let stdout =
        response("0 exact matches. 4 approximate:\nz.rs\n 1: fuzzy\na.rs\n 2: fuzzy\n 3: fuzzy");
    let parsed = parse(Class::Multi, Some(0), &stdout).unwrap();
    assert_eq!(
        parsed
            .answer
            .items
            .iter()
            .map(|item| item.line)
            .collect::<Vec<_>>(),
        [1, 2, 3]
    );
    assert!(!parsed.answer.empty);
}

#[test]
fn fff_distinguishes_no_hits_from_a_page_with_only_a_cursor() {
    for (class, text, empty) in [
        (Class::Multi, "0 matches.", true),
        (
            Class::Lookup,
            "No matching definitions or other matches found.",
            true,
        ),
        (Class::Multi, "\ncursor: 1", false),
    ] {
        let stdout = response(text);
        assert_eq!(
            parse(class, Some(0), &stdout).unwrap().answer,
            Answer {
                items: vec![],
                empty
            }
        );
    }
}

#[test]
fn fff_budget_counts_decoded_text_and_not_the_handshake() {
    let text = "z.rs\n 5: café(\"foo\")";
    let stdout = response(text).replace(
        "\"capabilities\":",
        &format!(
            "\"instructions\":\"{}\",\"capabilities\":",
            "word ".repeat(2200)
        ),
    );
    let parsed = parse(Class::Multi, Some(0), &stdout).unwrap();
    assert_eq!(parsed.budget, BudgetInput::Owned(text.into()));
    let cuts = crate::rivals::tokens::measure(parsed.budget, b"")
        .unwrap()
        .stdout;
    assert_eq!((cuts.at_2000, cuts.at_8000), (2, 2));
    assert_eq!(parsed.answer.items[0].stdout_line, 2);
}

#[test]
fn fff_rejects_invalid_framing_and_exit() {
    let stdout = response("0 matches.");
    let (init, reply) = stdout.split_at(INIT.len());
    let third = stdout.len();
    for (bad, at) in [
        (INIT.into(), INIT.len()),
        (format!("{reply}{init}"), 0),
        (format!("{init}{init}"), INIT.len()),
        (format!("{stdout}{reply}"), third),
        (
            format!("{stdout}{{\"jsonrpc\":\"2.0\",\"method\":\"notifications/message\"}}\n"),
            third,
        ),
        (stdout.trim_end_matches('\n').into(), stdout.len() - 1),
        (stdout.replace("2025-06-18", "2024-11-05"), 0),
        (stdout.replace("\"id\":2", "\"id\":\"2\""), INIT.len() + 24),
        (
            stdout.replace("\"id\":2,", "\"id\":2,\"error\":null,"),
            INIT.len(),
        ),
    ] {
        assert_eq!(
            parse(Class::Multi, Some(0), &bad).err(),
            Some(ArmError::Parse { byte: at }),
            "{bad}"
        );
    }
    assert_eq!(
        parse(Class::Multi, Some(1), &stdout).err(),
        Some(ArmError::Exit(1))
    );
    assert_eq!(
        parse(Class::Multi, None, &stdout).err(),
        Some(ArmError::Signal)
    );
}

#[test]
fn fff_requires_json_objects_and_the_tools_capability() {
    let content = r#"[{"type":"text","text":"a.rs\n 2: foo"}]"#;
    let stdout = response("a.rs\n 2: foo");
    let parsed = parse(Class::Multi, Some(0), &stdout).unwrap();
    let sites: Vec<_> = parsed
        .answer
        .items
        .iter()
        .map(|item| (item.path.as_str(), item.line))
        .collect();
    assert_eq!(sites, [("a.rs", 2)]);

    for bad in [
        format!("{INIT}[\"2.0\",2,{{\"content\":{content}}}]\n"),
        format!("{INIT}{{\"jsonrpc\":\"2.0\",\"id\":2,\"result\":[false,{content}]}}\n"),
        stdout.replace(
            r#"{"name":"fff","version":"0.11.0"}"#,
            r#"["fff","0.11.0"]"#,
        ),
        stdout.replace(r#""tools":{}"#, ""),
        stdout.replace(r#""tools":{}"#, r#""tools":false"#),
        stdout.replace(r#""tools":{}"#, r#""tools":{"listChanged":7}"#),
        stdout.replace(r#""capabilities":"#, r#""instructions":7,"capabilities":"#),
    ] {
        assert!(
            matches!(
                parse(Class::Multi, Some(0), &bad),
                Err(ArmError::Parse { .. })
            ),
            "{bad}"
        );
    }
}

#[test]
fn fff_rejects_tool_and_rpc_errors() {
    let error = r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32603,"message":"failed"}}"#;
    let error_marked =
        call(json!({"isError":true, "content":[{"type":"text", "text":"0 matches."}]}));
    for stdout in [format!("{INIT}{error}\n"), format!("{INIT}{error_marked}")] {
        assert_eq!(
            parse(Class::Multi, Some(0), &stdout).err(),
            Some(ArmError::ToolError)
        );
    }
}

#[test]
fn fff_requires_exactly_one_text_item() {
    for content in [
        json!([]),
        json!([{"type":"text", "text":"0 matches."}, {"type":"text", "text":"extra"}]),
        json!([{"type":"image", "data":"", "mimeType":"image/png"}]),
        json!([{"type":"text", "text":7}]),
    ] {
        let stdout = format!("{INIT}{}", call(json!({"content":content})));
        assert_eq!(
            parse(Class::Multi, Some(0), &stdout).err(),
            Some(ArmError::Parse { byte: INIT.len() })
        );
    }
}

#[test]
fn fff_rejects_unknown_lines_and_inconsistent_counts() {
    let oversized = format!("201/300 matches shown\nz.rs\n{}", " 1: match\n".repeat(201));
    let approximate = "0 exact matches. 1 approximate:\nz.rs\n 1: match";
    let approximate_with_cursor = format!("{approximate}\n\ncursor: 1");
    for (text, at) in [
        ("", 0),
        ("0 matches.\nunknown", "0 matches.\n".len()),
        ("z.rs\n 1: match\nunknown", "z.rs\n 1: match\n".len()),
        ("z.rs\n 1: match\n  2| context", "z.rs\n 1: match\n".len()),
        ("z.rs\n 1: match\n 0: invalid", "z.rs\n 1: match\n".len()),
        (
            "z.rs\n 1: match\n\ncursor: junk",
            "z.rs\n 1: match\n\n".len(),
        ),
        ("2/4 matches shown\nz.rs\n 1: match", 0),
        ("1/1 matches shown\nz.rs\n 1: match", 0),
        (&oversized, 0),
        ("0 exact matches. 4 approximate:\nz.rs\n 1: match", 0),
        // The cursor part starts at the blank separator.
        (&approximate_with_cursor, approximate.len() + 1),
        ("z.rs\n 1: match\n\ncursor: 01", "z.rs\n 1: match\n\n".len()),
    ] {
        let stdout = response(text);
        assert_eq!(
            parse(Class::Multi, Some(0), &stdout).err(),
            Some(ArmError::Parse { byte: at }),
            "{text}"
        );
    }
}

#[test]
fn fff_rejects_the_first_hit_over_the_page_limit() {
    let mut text = format!("z.rs\n{}", " 1: match\n".repeat(200));
    let stdout = response(&text);
    assert_eq!(
        parse(Class::Multi, Some(0), &stdout)
            .unwrap()
            .answer
            .items
            .len(),
        200
    );
    let byte = text.len();
    text.push_str(" 2: extra");
    assert_eq!(
        parse(Class::Multi, Some(0), &response(&text)).err(),
        Some(ArmError::Parse { byte })
    );
}

#[test]
fn fff_rejects_path_blocks_outside_the_universe() {
    for path in ["absent.rs", "/clone/z.rs", "../z.rs", "./z.rs"] {
        let stdout = response(&format!("{path}\n 1: match"));
        assert_eq!(
            parse(Class::Multi, Some(0), &stdout).err(),
            Some(ArmError::PathOutsideUniverse)
        );
    }
}

#[test]
fn fff_closes_input_only_after_a_complete_call_response() {
    let success = response("0 matches.");
    let failure = format!(
        "{INIT}{{\"jsonrpc\":\"2.0\",\"id\":2,\"error\":{{\"code\":-32603,\"message\":\"failed\"}}}}\n"
    );
    let request = format!("{INIT}{{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}}\n");
    for stdout in [INIT, success.trim_end_matches('\n'), &request] {
        assert!(!has_call_response(stdout.as_bytes()), "{stdout}");
    }
    for stdout in [&success, &failure, &format!("{success}partial next line")] {
        assert!(has_call_response(stdout.as_bytes()), "{stdout}");
    }
}
