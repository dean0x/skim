//! curl handler.
//!
//! A body goes out raw, or as the same JSON without whitespace. The text that
//! curl writes around a body (`-v`, `-i`, `-I`, the progress meter) stays.
//!
//! The one change on each path that captures the output, a failed run too: the
//! value of a credential header shows as `***`, and a notice counts the values.
//! `SKIM_PASSTHROUGH=1` streams curl. The dumps of `--trace` and
//! `--trace-ascii` are not masked.

use std::sync::LazyLock;

use regex::{Captures, Regex};

use crate::output::ParseResult;
use crate::runner::CommandOutput;

use super::compact_json;
use crate::analytics::CommandType;
use crate::cmd::ToolRunConfig;
use crate::cmd::execution::{run_tool_filtered, write_line_to_stderr};

const CONFIG: ToolRunConfig<'static> = ToolRunConfig {
    program: "curl",
    env_overrides: &[],
    install_hint: "Install curl: https://curl.se/",
    family: "infra",
    // A body is content: its escape sequences stay.
    skip_ansi_strip: true,
    command_type: CommandType::Infra,
    expected_exit_codes: &[],
    forward_stderr: false,
    skip_net_savings_guard: false,
    synthesize_success_line: None,
    raw_override: None,
    never_passthrough: false,
};

/// The headers whose value is a credential.
macro_rules! credential_headers {
    () => {
        "(?:proxy-authorization|authorization|set-cookie|cookie)"
    };
}

/// A header line of the `-v` trace. It is not tied to the start of a line: the
/// progress meter can stand before it.
static RE_TRACE_HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)([<>] ",
        credential_headers!(),
        r":[ \t]*)[^\r\n]+"
    ))
    .unwrap()
});

/// A request header of HTTP/2 or HTTP/3 in the trace: `[name: value]`.
static RE_TRACE_BRACKET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)(\[",
        credential_headers!(),
        r":[ \t]*)[^\r\n]+(\])"
    ))
    .unwrap()
});

/// The trace line of the cookie store.
static RE_TRACE_COOKIE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"((?:Added|Replaced) cookie [^=\r\n]+=")[^\r\n]*(" for domain )"#).unwrap()
});

/// A header line of a response that `-i` or `-I` prints.
static RE_HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?im)^(",
        credential_headers!(),
        r":[ \t]*)[^\r\n]+"
    ))
    .unwrap()
});

static RE_STATUS_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^HTTP/[\d.]+ \d{3}").unwrap());

/// Run `skim curl [args...]`.
pub(crate) fn run(
    args: &[String],
    ctx: &crate::cmd::RunContext,
) -> anyhow::Result<std::process::ExitCode> {
    // Skim adds no flag: what curl prints is what the user asked for.
    run_tool_filtered(CONFIG, args, ctx, mask_output, parse_impl)
}

/// A view only of a body that is one JSON document.
fn parse_impl(output: &CommandOutput) -> ParseResult<String> {
    match compact_json(&output.stdout) {
        Some(view) => ParseResult::Full(view),
        None => ParseResult::Passthrough(output.stdout.clone()),
    }
}

/// Mask the credential values of the trace and of the response headers.
fn mask_output(output: CommandOutput) -> CommandOutput {
    let mut count = 0;
    let stderr = mask_trace(&output.stderr, &mut count);
    let stdout = mask_stdout(&output.stdout, &mut count);
    if count == 0 {
        return output;
    }
    let noun = if count == 1 { "value" } else { "values" };
    // A closed stderr is no reason to fail the command.
    let _ = write_line_to_stderr(&format!(
        "[skim] curl: {count} credential {noun} shown as ***. SKIM_PASSTHROUGH=1 shows them"
    ));
    CommandOutput {
        stdout,
        stderr,
        ..output
    }
}

/// `text` with `***` for the value that stands after group 1, up to group 2.
fn mask(pattern: &Regex, text: &str, count: &mut usize) -> String {
    pattern
        .replace_all(text, |found: &Captures<'_>| {
            *count += 1;
            let end = found.get(2).map_or("", |group| group.as_str());
            format!("{}***{end}", &found[1])
        })
        .into_owned()
}

fn mask_trace(trace: &str, count: &mut usize) -> String {
    [&RE_TRACE_HEADER, &RE_TRACE_BRACKET, &RE_TRACE_COOKIE]
        .into_iter()
        .fold(trace.to_string(), |text, pattern| {
            mask(pattern, &text, count)
        })
}

/// stdout holds a trace only with `--stderr -`. Else the credentials can stand
/// only in the header blocks of `-i` and `-I`: a body stays as it is.
fn mask_stdout(stdout: &str, count: &mut usize) -> String {
    if stdout.starts_with('*') && stdout.contains("\n> ") {
        let trace = mask_trace(stdout, count);
        return mask(&RE_HEADER, &trace, count);
    }
    let (headers, body) = stdout.split_at(header_blocks_len(stdout));
    let mut masked = mask(&RE_HEADER, headers, count);
    masked.push_str(body);
    masked
}

/// The length of the header blocks at the start of `text`. Each block starts
/// with a status line and ends with an empty line.
fn header_blocks_len(text: &str) -> usize {
    let mut len = 0;
    let mut in_block = false;
    for line in text.split_inclusive('\n') {
        if in_block {
            in_block = !line.trim_end_matches(['\r', '\n']).is_empty();
        } else if RE_STATUS_LINE.is_match(line) {
            in_block = true;
        } else {
            break;
        }
        len += line.len();
    }
    len
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::test_utils::{make_output, make_output_full};

    #[test]
    fn a_json_body_has_a_view_without_whitespace() {
        let output = make_output("{\n  \"a\": \"two  spaces\",\n  \"b\": 1.50\n}\n");

        let ParseResult::Full(view) = parse_impl(&output) else {
            panic!("a JSON body must have a view");
        };
        assert_eq!(view, "{\"a\":\"two  spaces\",\"b\":1.50}");
    }

    #[test]
    fn a_body_that_is_not_one_json_document_is_raw() {
        for body in [
            "plain text",
            "{\"a\":1}{\"b\":2}",
            "{\"a\": 1}\n200",
            "HTTP/1.1 200 OK\r\n\r\n{}",
        ] {
            let ParseResult::Passthrough(raw) = parse_impl(&make_output(body)) else {
                panic!("{body:?} must be raw");
            };
            assert_eq!(raw, body);
        }
    }

    #[test]
    fn each_credential_of_the_trace_is_masked() {
        let trace = concat!(
            "> Proxy-Authorization: Basic invented-1\r\n",
            "12:00:00.000000 > authorization: Bearer invented-2\r\n",
            "* h2h3 [cookie: a=invented-3; b=[x]]\n",
            "* Replaced cookie sid=\"invented-4\" for domain example.com, path /\n",
            "\r  0     0    0     0< Set-Cookie: sid=invented-5\r\n",
            "< Content-Type: text/plain\r\n",
        );

        let masked = mask_output(make_output_full("", trace, Some(0)));

        assert!(!masked.stderr.contains("invented"), "{}", masked.stderr);
        assert_eq!(masked.stderr.matches("***").count(), 5);
        assert!(masked.stderr.ends_with("< Content-Type: text/plain\r\n"));
    }

    #[test]
    fn a_body_after_the_headers_stays() {
        let body = "Authorization: a word of the body\n> Cookie: a word of the body\n";
        let text = format!("HTTP/2 200 \r\nset-cookie: sid=invented\r\n\r\n{body}");

        let masked = mask_output(make_output(&text));

        assert_eq!(
            masked.stdout,
            format!("HTTP/2 200 \r\nset-cookie: ***\r\n\r\n{body}")
        );
    }

    #[test]
    fn a_trace_on_stdout_is_masked() {
        let text = concat!(
            "*   Trying 192.0.2.1:80...\n",
            "> Cookie: sid=invented-1\r\n",
            "Set-Cookie: sid=invented-2\r\n",
        );

        let masked = mask_output(make_output(text));

        assert!(!masked.stdout.contains("invented"), "{}", masked.stdout);
    }

    #[test]
    fn an_output_without_credentials_stays() {
        let output = make_output_full("Cookie: a word\n", "< Server: x\r\n", Some(22));

        let same = mask_output(output);

        assert_eq!(same.stdout, "Cookie: a word\n");
        assert_eq!(same.stderr, "< Server: x\r\n");
        assert_eq!(same.exit_code, Some(22));
    }
}
