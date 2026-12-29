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

/// The headers whose value is a credential: the HTTP ones, and the usual names
/// of an API key or token.
macro_rules! credential_headers {
    () => {
        concat!(
            "(?:proxy-authorization|authorization|set-cookie|cookie",
            "|x-api-key|api-key|x-goog-api-key|private-token",
            "|x-auth-token|x-vault-token|x-amz-security-token)"
        )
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

/// A line of the cookie jar that `-c -` writes. The value is the last field.
static RE_JAR_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?m)^((?:#HttpOnly_)?[^\t\r\n#]*\t(?:TRUE|FALSE)\t[^\t\r\n]*",
        r"\t(?:TRUE|FALSE)\t\d+\t[^\t\r\n]*\t)[^\t\r\n]+"
    ))
    .unwrap()
});

/// The first line of a cookie jar.
const JAR_TITLE: &str = "# Netscape HTTP Cookie File";

/// The request line of the `-v` trace.
static RE_REQUEST_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"> [A-Z]+ \S+ HTTP/\d").unwrap());

/// The first line of an answer. It is not tied to the start of a line: the body before
/// it can end without a newline. Group 1 is there if the line has the end that HTTP asks
/// for.
static RE_STATUS_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"HTTP/[\d.]+ \d{3}\b[^\r\n]*(?:(\r\n)|\n|$)").unwrap());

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
    // stderr holds no body, so a header line without a trace mark is masked
    // too: `-D /dev/stderr` writes such lines.
    let stderr = mask_messages(&output.stderr, &mut count);
    let stderr = mask_jar(stderr, &mut count);
    let stdout = mask_stdout(&output.stdout, &mut count);
    let stdout = mask_jar(stdout, &mut count);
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

/// The trace and the header lines of a text that is not a body.
fn mask_messages(text: &str, count: &mut usize) -> String {
    let trace = mask_trace(text, count);
    mask(&RE_HEADER, &trace, count)
}

/// Mask the values of a cookie jar. A text without the title of a jar stays.
fn mask_jar(mut text: String, count: &mut usize) -> String {
    if let Some(at) = text.find(JAR_TITLE) {
        let jar = mask(&RE_JAR_LINE, &text[at..], count);
        text.replace_range(at.., &jar);
    }
    text
}

/// stdout holds the messages of curl only with `--stderr -`. Else a header can
/// stand only in the header blocks of `-i` and `-I`: a body stays as it is.
fn mask_stdout(stdout: &str, count: &mut usize) -> String {
    // The progress meter or the request line shows that the messages are here.
    if stdout.starts_with("  % Total") || RE_REQUEST_LINE.is_match(stdout) {
        return mask_messages(stdout, count);
    }
    let mut masked = String::with_capacity(stdout.len());
    let mut rest = stdout;
    let any_line_end = RE_STATUS_LINE.captures(stdout).is_some_and(|first| {
        first.get(0).is_some_and(|line| line.start() == 0) && first.get(1).is_none()
    });
    while let Some(start) = next_header_block(rest, any_line_end) {
        let (body, block) = rest.split_at(start);
        let (headers, after) = block.split_at(header_block_len(block));
        masked.push_str(body);
        masked.push_str(&mask(&RE_HEADER, headers, count));
        rest = after;
    }
    masked.push_str(rest);
    masked
}

/// The start of the next header block in `rest`. curl prints the answers of more than
/// one address one after the other.
///
/// A body can show an answer as an example. So only a line with the end that HTTP asks
/// for, CRLF, starts a block. `any_line_end` is for an output whose first line is a status
/// line without that end. A known limit: a body with CRLF lines that looks like an HTTP
/// answer can show `***`.
fn next_header_block(rest: &str, any_line_end: bool) -> Option<usize> {
    RE_STATUS_LINE
        .captures_iter(rest)
        .find(|found| any_line_end || found.get(1).is_some())
        .and_then(|found| found.get(0))
        .map(|line| line.start())
}

/// The length of the header block at the start of `text`: up to and with its first
/// empty line.
fn header_block_len(text: &str) -> usize {
    let mut len = 0;
    for line in text.split_inclusive('\n') {
        len += line.len();
        if line.trim_end_matches(['\r', '\n']).is_empty() {
            break;
        }
    }
    len
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::test_utils::{load_fixture, make_output, make_output_full};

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
    fn test_header_extraction_redacts_auth() {
        let input = "HTTP/1.1 200 OK\nAuthorization: Bearer secret-token\n\n{\"ok\":true}\n";

        let masked = mask_output(make_output(input));

        assert_eq!(
            masked.stdout,
            "HTTP/1.1 200 OK\nAuthorization: ***\n\n{\"ok\":true}\n"
        );
    }

    #[test]
    fn test_header_extraction_redacts_proxy_auth() {
        // Proxy-Authorization carries the same credential material as
        // Authorization.
        let input = "HTTP/1.1 200 OK\nProxy-Authorization: Basic dXNlcjpwYXNz\n\n{\"ok\":true}\n";

        let masked = mask_output(make_output(input));

        assert_eq!(
            masked.stdout,
            "HTTP/1.1 200 OK\nProxy-Authorization: ***\n\n{\"ok\":true}\n"
        );
    }

    #[test]
    fn test_header_extraction_set_cookie_count() {
        let input = load_fixture("infra", "curl_headers_body.txt");

        let masked = mask_output(make_output(&input));

        assert_eq!(masked.stdout.matches("Set-Cookie: ***\n").count(), 2);
        for value in ["abc123", "xyz789"] {
            assert!(!masked.stdout.contains(value), "{}", masked.stdout);
        }
    }

    #[test]
    fn test_verbose_response_headers() {
        let trace = load_fixture("infra", "curl_verbose_headers.txt");

        let masked = mask_output(make_output_full("", &trace, Some(0))).stderr;

        assert_eq!(masked.matches("< set-cookie: ***\n").count(), 2);
        for value in ["sk-secret-token", "sid=abc", "token=xyz"] {
            assert!(!masked.contains(value), "{masked}");
        }
        assert!(masked.contains("> Authorization: ***\n"), "{masked}");
        assert!(masked.contains("< HTTP/2 200"), "{masked}");
        assert!(
            masked.contains("< content-type: application/json\n"),
            "{masked}"
        );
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
            "> GET /x HTTP/1.1\r\n",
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
