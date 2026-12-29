use std::process::ExitCode;
use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::cmd::execution::knows_fields;
use crate::output::ParseResult;
use crate::output::canonical::{PkgOperation, PkgResult, ReportsFailure};
use crate::output::kept_lines::{Line, lines_of_view};
use crate::runner::CommandOutput;

use super::combine_output;

static RE_YARN_AUDIT_VULN: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+)\s+vulnerabilit").expect("valid regex"));

/// yarn classic v1 `audit` encodes severity in a bitmask exit code that is
/// OR-combined across all reported severities: 1=INFO, 2=LOW, 4=MODERATE,
/// 8=HIGH, 16=CRITICAL. Any non-zero combination therefore lands in `1..=31`
/// and means "ran fine, vulnerabilities found" — exactly the case the NDJSON
/// parser exists to compress. Without the full range, a HIGH-only run (exit 8)
/// would be misclassified as an unexpected failure and raw-forwarded (#317).
const YARN_AUDIT_EXIT_CODES: &[i32] = &[
    1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26,
    27, 28, 29, 30, 31,
];

pub(super) fn run_audit(
    args: &[String],
    show_stats: bool,
    _json_output: bool,
    rec: crate::analytics::RecordingContext<'_>,
) -> anyhow::Result<ExitCode> {
    super::run_pkg_subcommand(
        super::PkgSubcommandConfig {
            program: "yarn",
            subcommand: "audit",
            stdin: crate::cmd::stdin_wait::StdinRead::ToEof,
            expected_exit_codes: YARN_AUDIT_EXIT_CODES,
            forward_stderr: false,
            env_overrides: &[("NO_COLOR", "1")],
            install_hint: "Install Yarn: npm install -g yarn",
        },
        args,
        show_stats,
        rec,
        |_cmd_args| {},
        parse_audit,
    )
}

fn parse_audit(output: &CommandOutput) -> ParseResult<PkgResult> {
    // Tier 1: NDJSON
    if let Some(result) = try_parse_ndjson(&output.stdout) {
        return ParseResult::Full(result);
    }

    // Tier 2: Regex
    let combined = combine_output(output);
    if let Some(result) = try_parse_regex(&combined) {
        return ParseResult::Degraded(
            result,
            vec!["yarn audit: structured parse failed, using regex".to_string()],
        );
    }

    ParseResult::Passthrough(combined.into_owned())
}

/// The lines of a yarn audit without a finding.
static RE_YARN_QUIET_AUDIT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"^(?:yarn audit v[\d.]+|0 vulnerabilities found - Packages audited: \d+|",
        r"Done in [\d.]+s\.)$",
    ))
    .expect("valid regex")
});

/// Parse `yarn audit --json`: one `auditAdvisory` event for each vulnerable path, and
/// one `auditSummary` event at the end.
///
/// The view is complete if it shows each finding with all its fields, and the counts of
/// the summary are the counts of the findings.
fn try_parse_ndjson(stdout: &str) -> Option<PkgResult> {
    let mut events = Vec::new();
    let mut knows_each_event = true;
    for line in stdout.lines().filter(|line| !line.trim().is_empty()) {
        match serde_json::from_str::<Value>(line) {
            Ok(event) => events.push(event),
            Err(_) => knows_each_event = false,
        }
    }
    if events.is_empty() {
        return None;
    }

    let mut findings = Vec::new();
    let mut summaries = Vec::new();
    for event in &events {
        let data = event.get("data");
        match (event.get("type").and_then(Value::as_str), data) {
            (Some("auditAdvisory"), Some(data)) => findings.push(data),
            (Some("auditSummary"), Some(data)) => summaries.push(data),
            _ => knows_each_event = false,
        }
        knows_each_event &= knows_fields(event, &["type", "data"]);
    }

    let of_severity = |severity: &str| {
        let has_it = |data: &&&Value| {
            data.pointer("/advisory/severity").and_then(Value::as_str) == Some(severity)
        };
        findings.iter().filter(has_it).count()
    };
    let found = Counts {
        total: findings.len(),
        by_severity: SEVERITIES.map(of_severity),
    };
    let summary = summaries.first().and_then(|data| Counts::of_summary(data));
    let mut lines: Vec<String> = findings
        .iter()
        .filter_map(|data| finding_line(data, &findings))
        .collect();
    let complete = knows_each_event
        && summaries.len() == 1
        && summary.as_ref() == Some(&found)
        && lines.len() == findings.len();
    lines.extend(summaries.first().and_then(|data| dependency_line(data)));

    // The counts of the summary, if it has a finding, are the counts of yarn.
    let counts = summary.filter(|counts| counts.total > 0).unwrap_or(found);
    let [critical, high, moderate, low, _] = counts.by_severity;
    let total = counts.total;
    let operation = PkgOperation::Audit {
        critical,
        high,
        moderate,
        low,
        total,
    };
    let result = PkgResult::new("yarn".to_string(), operation, total == 0, lines);
    Some(result.complete_if(complete))
}

const SEVERITIES: [&str; 5] = ["critical", "high", "moderate", "low", "info"];

/// The fields of the summary that count the packages of the audit.
const DEPENDENCIES: [&str; 4] = [
    "dependencies",
    "devDependencies",
    "optionalDependencies",
    "totalDependencies",
];

#[derive(PartialEq)]
struct Counts {
    total: usize,
    /// In the order of [`SEVERITIES`].
    by_severity: [usize; SEVERITIES.len()],
}

impl Counts {
    /// The counts of an `auditSummary` event. `vulnerabilities` is their sum, or an object
    /// with one count for each severity. `None` for a field that skim does not know.
    fn of_summary(data: &Value) -> Option<Self> {
        let vulnerabilities = data.get("vulnerabilities")?;
        let known: Vec<&str> = ["vulnerabilities"]
            .into_iter()
            .chain(SEVERITIES)
            .chain(DEPENDENCIES)
            .collect();
        if !knows_fields(data, &known) {
            return None;
        }
        let of = |counts: &Value| {
            SEVERITIES.map(|name| counts.get(name).and_then(Value::as_u64).unwrap_or(0) as usize)
        };
        if let Some(total) = vulnerabilities.as_u64() {
            return Some(Self {
                total: total as usize,
                by_severity: of(data),
            });
        }
        let by_severity = of(vulnerabilities);
        knows_fields(vulnerabilities, &SEVERITIES).then(|| Self {
            total: by_severity.iter().sum(),
            by_severity,
        })
    }
}

/// `1234 lodash@4.17.15: Prototype Pollution (high) https://... path: a>lodash (dev)`: one
/// vulnerable path. `None` if this line can not show each field, for example a text about
/// the advisory, or a path of it that has no finding in `all`.
fn finding_line(data: &Value, all: &[&Value]) -> Option<String> {
    const FLAGS: [&str; 3] = ["dev", "bundled", "optional"];
    let (resolution, advisory) = (data.get("resolution")?, data.get("advisory")?);
    let versions = advisory.get("findings")?.as_array()?;
    let known = knows_fields(data, &["resolution", "advisory"])
        && knows_fields(resolution, &["id", "path", "dev", "bundled", "optional"])
        && knows_fields(
            advisory,
            &["id", "module_name", "severity", "title", "url", "findings"],
        )
        && versions
            .iter()
            .all(|finding| knows_fields(finding, &["version", "paths"]));
    let id = advisory.get("id")?;
    if !known || resolution.get("id") != Some(id) {
        return None;
    }

    let path = resolution.get("path")?;
    let mut version = None;
    for finding in versions {
        for vulnerable in finding.get("paths")?.as_array()? {
            if vulnerable == path {
                version = finding.get("version")?.as_str();
            }
            let has_a_finding = all.iter().any(|data| {
                data.pointer("/resolution/path") == Some(vulnerable)
                    && data.pointer("/resolution/id") == Some(id)
            });
            if !has_a_finding {
                return None;
            }
        }
    }
    let mut flags = String::new();
    for name in FLAGS {
        if resolution.get(name).is_some_and(|flag| flag != false) {
            flags.push_str(&format!(" ({name})"));
        }
    }
    let text = |field| advisory.get(field).and_then(Value::as_str);
    Some(format!(
        "{} {}@{}: {} ({}) {} path: {}{flags}",
        id.as_u64()?,
        text("module_name")?,
        version?,
        text("title")?,
        text("severity")?,
        text("url")?,
        path.as_str()?,
    ))
}

/// `dependencies: 150 devDependencies: 25`: the counts of packages that the summary has.
fn dependency_line(summary: &Value) -> Option<String> {
    let counts: Vec<String> = DEPENDENCIES
        .iter()
        .filter_map(|name| Some(format!("{name}: {}", summary.get(name)?)))
        .collect();
    (!counts.is_empty()).then(|| counts.join(" "))
}

fn try_parse_regex(text: &str) -> Option<PkgResult> {
    if !text.contains("vulnerabilit") && !text.contains("audit") {
        return None;
    }

    let total = RE_YARN_AUDIT_VULN
        .captures(text)
        .and_then(|c| c[1].parse::<usize>().ok())
        .unwrap_or(0);

    let other = lines_of_view(text.lines(), |line| {
        match RE_YARN_QUIET_AUDIT.is_match(line) {
            true => Line::Known,
            false => Line::Unknown,
        }
    });
    let complete = other.is_some();
    let result = PkgResult::new(
        "yarn".to_string(),
        PkgOperation::Audit {
            critical: 0,
            high: 0,
            moderate: 0,
            low: 0,
            total,
        },
        total == 0,
        other.unwrap_or_default(),
    );
    Some(result.complete_if(complete))
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    const YARN_AUDIT_NDJSON: &str = r#"{"type":"auditAdvisory","data":{"resolution":{"id":1234,"path":"lodash>proto"},"advisory":{"module_name":"lodash","severity":"high","title":"Prototype Pollution"}}}
{"type":"auditSummary","data":{"vulnerabilities":2,"critical":0,"high":2,"moderate":0,"low":0,"info":0}}"#;

    const YARN_AUDIT_CLEAN: &str = r#"{"type":"auditSummary","data":{"vulnerabilities":0,"critical":0,"high":0,"moderate":0,"low":0,"info":0}}"#;

    #[test]
    fn test_yarn_audit_tier1_fail() {
        let result = try_parse_ndjson(YARN_AUDIT_NDJSON);
        assert!(result.is_some(), "Expected NDJSON parse to succeed");
        let r = result.unwrap();
        // vulnerabilities > 0 means not success
        assert!(!r.success);
    }

    #[test]
    fn test_yarn_audit_tier1_pass() {
        let result = try_parse_ndjson(YARN_AUDIT_CLEAN);
        assert!(result.is_some());
        let r = result.unwrap();
        assert!(r.success && r.is_complete());
    }

    /// The report of one advisory with two vulnerable paths.
    fn report() -> String {
        let finding = |path: &str, dev: bool| {
            format!(
                r#"{{"type":"auditAdvisory","data":{{"resolution":{{"id":7,"path":"{path}","dev":{dev},"bundled":false,"optional":false}},"advisory":{{"id":7,"module_name":"b","severity":"high","title":"T","url":"https://x/7","findings":[{{"version":"1.0.0","paths":["b"]}},{{"version":"2.0.0","paths":["a>b"]}}]}}}}}}"#
            )
        };
        let summary = r#"{"type":"auditSummary","data":{"vulnerabilities":{"info":0,"low":0,"moderate":0,"high":2,"critical":0},"dependencies":9,"totalDependencies":9}}"#;
        format!(
            "{}\n{}\n{summary}\n",
            finding("b", false),
            finding("a>b", true)
        )
    }

    #[test]
    fn a_complete_report_shows_each_finding_with_all_its_fields() {
        let result = try_parse_ndjson(&report()).unwrap();

        assert!(result.is_complete());
        assert_eq!(
            result.to_string(),
            "yarn audit critical: 0 high: 2 moderate: 0 low: 0 total: 2\n \
             7 b@1.0.0: T (high) https://x/7 path: b\n \
             7 b@2.0.0: T (high) https://x/7 path: a>b (dev)\n \
             dependencies: 9 totalDependencies: 9"
        );
    }

    #[test]
    fn a_report_with_a_fact_outside_the_view_is_not_complete() {
        let report = report();
        let without_line = |number: usize| -> String {
            let lines = report.lines().enumerate();
            let kept = lines.filter(|(index, _)| *index != number);
            kept.map(|(_, line)| format!("{line}\n")).collect()
        };
        for text in [
            // A text about the advisory, or a field that skim does not know.
            report.replace(r#""title":"T""#, r#""title":"T","overview":"Long.""#),
            report.replace(r#""dependencies":9"#, r#""muted":9"#),
            // The counts of the summary are not the counts of the findings.
            report.replace(r#""high":2"#, r#""high":3"#),
            report
                .replace(r#""high":2"#, r#""high":1,"low":1"#)
                .replacen(r#""low":0,"#, "", 1),
            // A path without its own finding, no summary, and a line that is no event.
            without_line(1).replace(r#""high":2"#, r#""high":1"#),
            without_line(2),
            format!("{report}no event\n"),
            format!("{}\n{report}", r#"{"type":"error","data":"cause"}"#),
        ] {
            assert_ne!(text, report);
            assert!(!try_parse_ndjson(&text).unwrap().is_complete(), "{text}");
        }
    }

    /// #322: yarn classic v1 `audit` encodes severity in a bitmask exit code
    /// (1=INFO, 2=LOW, 4=MODERATE, 8=HIGH, 16=CRITICAL, OR-combined). Every
    /// reachable non-zero combination must be declared expected so a findings
    /// run (e.g. exit 8 for HIGH) is compressed, not raw-forwarded.
    #[test]
    fn test_yarn_audit_exit_codes_cover_severity_bitmask() {
        for severity_flag in [1, 2, 4, 8, 16] {
            assert!(
                YARN_AUDIT_EXIT_CODES.contains(&severity_flag),
                "severity flag {severity_flag} must be an expected exit code"
            );
        }
        // Representative OR-combinations: HIGH|CRITICAL and all severities.
        assert!(YARN_AUDIT_EXIT_CODES.contains(&24)); // 8 | 16
        assert!(YARN_AUDIT_EXIT_CODES.contains(&31)); // 1|2|4|8|16
        // Exactly the non-zero bitmask range — 0 stays Success, 32+ stays an
        // unexpected failure and is forwarded raw.
        assert_eq!(YARN_AUDIT_EXIT_CODES.first(), Some(&1));
        assert_eq!(YARN_AUDIT_EXIT_CODES.last(), Some(&31));
        assert!(!YARN_AUDIT_EXIT_CODES.contains(&0));
        assert!(!YARN_AUDIT_EXIT_CODES.contains(&32));
    }

    #[test]
    fn test_yarn_audit_tier3_passthrough() {
        let output = CommandOutput {
            stdout: "unrecognized garbage".to_string(),
            stderr: String::new(),
            exit_code: Some(1),
            duration: std::time::Duration::ZERO,
        };
        let result = parse_audit(&output);
        assert!(
            result.is_passthrough(),
            "Expected Passthrough, got {}",
            result.tier_name()
        );
    }
}
