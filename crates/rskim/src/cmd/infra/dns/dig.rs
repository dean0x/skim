//! dig handler.
//!
//! The view of an answer leaves out only the header lines of the tool and the
//! blank lines, behind a line that counts them. It is served only if each status
//! is `NOERROR` and each line of the answer has a known form. Else the output is
//! raw, so a `SERVFAIL`, a warning and an unknown line stay as dig wrote them.

use std::sync::LazyLock;

use regex::RegexSet;

use crate::output::ParseResult;
use crate::runner::CommandOutput;

use super::super::without_known_lines;
use crate::analytics::CommandType;
use crate::cmd::{ToolRunConfig, run_tool};

const CONFIG: ToolRunConfig<'static> = ToolRunConfig {
    program: "dig",
    env_overrides: &[],
    install_hint: "Install via: apt install dnsutils / brew install bind",
    family: "infra",
    // dig separates the fields of a record with TABs. They must stay.
    skip_ansi_strip: true,
    command_type: CommandType::Infra,
    expected_exit_codes: &[],
    forward_stderr: false,
    skip_net_savings_guard: false,
    synthesize_success_line: None,
    raw_override: None,
    never_passthrough: false,
};

/// The status line of an answer that succeeded.
const NOERROR: &str = ";; ->>HEADER<<- opcode: QUERY, status: NOERROR, id: ";

/// Whole lines that tell nothing that a reader can act on.
static NOISE: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new([
        r"^$",
        r"^; <<>> DiG .*<<>>.*$",
        r"^; \(\d+ servers? found\)$",
        r"^;; global options: \+cmd$",
        r"^;; Got answer:$",
        r"^;; OPT PSEUDOSECTION:$",
        r"^; EDNS: version: 0, flags:; udp: \d+$",
        r"^; COOKIE: [0-9a-f]+ \(good\)$",
        r"^;; WHEN: .+$",
        r"^;; MSG SIZE +rcvd: \d+$",
    ])
    .unwrap()
});

/// Whole lines of an answer that the view keeps.
static ANSWER: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new([
        r"^;; ->>HEADER<<- opcode: QUERY, status: NOERROR, id: \d+$",
        r"^;; flags:[a-z ]*; QUERY: \d+, ANSWER: \d+, AUTHORITY: \d+, ADDITIONAL: \d+$",
        r"^;; (?:QUESTION|ANSWER|AUTHORITY|ADDITIONAL) SECTION:$",
        // A question, then a record.
        r"^;[^;\s]\S*\s+(?:IN|CH|HS)\s+[A-Z0-9]+$",
        r"^[^;\s]\S*\s+\d+\s+(?:IN|CH|HS)\s+[A-Z0-9]+\s+\S.*$",
        r"^;; Query time: \d+ [mu]?sec$",
        r"^;; SERVER: \S.*$",
    ])
    .unwrap()
});

/// Run `skim dig [args...]`.
pub(crate) fn run_dig(
    args: &[String],
    ctx: &crate::cmd::RunContext,
) -> anyhow::Result<std::process::ExitCode> {
    run_tool(CONFIG, args, ctx, |_| {}, parse_impl)
}

fn parse_impl(output: &CommandOutput) -> ParseResult<String> {
    match view(&output.stdout) {
        Some(view) => ParseResult::Full(view),
        None => ParseResult::Passthrough(output.stdout.clone()),
    }
}

fn view(text: &str) -> Option<String> {
    let has_status = text.lines().any(|line| line.starts_with(NOERROR));
    let is_known = |line: &str| NOISE.is_match(line) || ANSWER.is_match(line);
    if !has_status || !text.lines().all(is_known) {
        return None;
    }
    without_known_lines("dig", "header and blank lines", text, |line| {
        NOISE.is_match(line)
    })
    .map(|(marker, kept)| format!("{marker}\n{kept}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::test_utils::load_fixture;

    #[test]
    fn a_noerror_answer_keeps_each_record() {
        for fixture in [
            "dig_a_record.txt",
            "dig_aaaa_record.txt",
            "dig_multi_answer.txt",
            "dig_mx_record.txt",
        ] {
            let text = load_fixture("infra", fixture);

            let shown = view(&text).unwrap_or_else(|| panic!("{fixture} must have a view"));

            for record in text
                .lines()
                .filter(|line| !line.is_empty() && !line.starts_with(';'))
            {
                assert!(shown.contains(record), "{fixture}: lost `{record}`");
            }
            assert!(shown.len() < text.len(), "{fixture}");
        }
    }

    #[test]
    fn an_answer_that_is_not_noerror_has_no_view() {
        assert_eq!(view(&load_fixture("infra", "dig_nxdomain.txt")), None);
        assert_eq!(view(&load_fixture("infra", "dig_short.txt")), None);
    }

    #[test]
    fn one_status_that_is_not_noerror_stops_the_view() {
        let good = load_fixture("infra", "dig_a_record.txt");
        let two = format!("{good}{}", good.replace("NOERROR", "SERVFAIL"));

        assert_eq!(view(&two), None);
    }

    #[test]
    fn a_warning_stops_the_view() {
        let text = format!(
            "{};; WARNING: recursion requested but not available\n",
            load_fixture("infra", "dig_a_record.txt")
        );

        assert_eq!(view(&text), None);
    }
}
