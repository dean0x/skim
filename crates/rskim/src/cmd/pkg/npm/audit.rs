//! npm audit parser.
//!
//! # AD-PKG-18 (2026-04-11) — advisory ID extraction mirrors `cargo audit`
//!
//! `cargo audit` includes GHSA/RUSTSEC IDs in its details (see `pkg/cargo.rs`).
//! npm audit details previously omitted IDs, making it impossible to look up
//! the advisory without knowing the package name.  This module now extracts
//! the GHSA ID from `via[i]["url"]` using RE_GHSA. For advisories without a
//! GHSA URL (legacy numeric `source` IDs), the fallback is `NPM-{source}`.
//! For entries with no extractable identifier, `"unknown"` is used.
//! Each advisory of a package has its own line, with its own severity.
//! The same advisory-ID convention applies to `pnpm audit` (see `pkg/pnpm.rs`).

use std::process::ExitCode;
use std::sync::LazyLock;

use regex::Regex;

use crate::cmd::execution::knows_fields;
use crate::cmd::user_has_flag;
use crate::output::ParseResult;
use crate::output::canonical::{PkgOperation, PkgResult, ReportsFailure};
use crate::runner::CommandOutput;

use super::combine_output;

// ============================================================================
// Static regex patterns
// ============================================================================

static RE_NPM_VULNS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+)\s+vulnerabilit(?:y|ies)\s*\(([^)]+)\)").unwrap());
static RE_NPM_VULN_COUNT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(\d+)\s+(critical|high|moderate|low|info)").unwrap());

/// Pattern to extract a GHSA advisory ID from a GitHub advisory URL.
///
/// Matches the canonical GitHub advisory URL structure:
/// `https://github.com/advisories/GHSA-xxxx-yyyy-zzzz`
/// The ID itself is `GHSA-` followed by 14–19 word chars (hyphens/alphanumerics).
static RE_GHSA: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(GHSA-[\w-]{14,19})").unwrap());

pub(super) fn run_audit(
    args: &[String],
    show_stats: bool,
    json_output: bool,
    rec: crate::analytics::RecordingContext<'_>,
) -> anyhow::Result<ExitCode> {
    super::run_pkg_subcommand(
        super::PkgSubcommandConfig {
            program: "npm",
            subcommand: "audit",
            stdin: crate::cmd::stdin_wait::StdinRead::ToEof,
            expected_exit_codes: &[1],
            forward_stderr: false,
            env_overrides: &[("NO_COLOR", "1")],
            install_hint: "Install Node.js from https://nodejs.org",
        },
        args,
        show_stats,
        rec,
        |cmd_args| {
            if json_output && !user_has_flag(cmd_args, &["--json"]) {
                cmd_args.push("--json".to_string());
            }
        },
        parse_audit,
    )
}

fn parse_audit(output: &CommandOutput) -> ParseResult<PkgResult> {
    // Tier 1: JSON
    if let Some(result) = try_parse_audit_json(&output.stdout) {
        return ParseResult::Full(result);
    }

    // Tier 2: Regex
    let combined = combine_output(output);
    if let Some(result) = try_parse_audit_regex(&combined) {
        return ParseResult::Degraded(
            result,
            vec!["npm audit: JSON parse failed, using regex".to_string()],
        );
    }

    // Tier 3: Passthrough
    ParseResult::Passthrough(combined.into_owned())
}

/// `GHSA-29mw-wpgm-hmr9 lodash: Prototype Pollution (critical)`, with the severity of
/// the advisory. `None` if `item` is no advisory with a title.
///
/// The ID comes from the GitHub URL, else from the number of the npm advisory.
fn advisory_line(package: &str, item: &serde_json::Value) -> Option<String> {
    let text = |field| item.get(field).and_then(serde_json::Value::as_str);
    let title = text("title").filter(|title| !title.is_empty())?;
    let severity = text("severity").unwrap_or("unknown");
    let ghsa = text("url").and_then(|url| RE_GHSA.captures(url));
    let source = item.get("source").and_then(|source| {
        source
            .as_u64()
            .or_else(|| source.as_str().and_then(|text| text.parse().ok()))
    });
    let id = match (ghsa, source) {
        (Some(ghsa), _) => ghsa[1].to_string(),
        (None, Some(number)) => format!("NPM-{number}"),
        (None, None) => "unknown".to_string(),
    };
    Some(format!("{id} {package}: {title} ({severity})"))
}

fn try_parse_audit_json(stdout: &str) -> Option<PkgResult> {
    let value: serde_json::Value = serde_json::from_str(stdout).ok()?;

    // npm 7+ audit format
    let vulns = value.get("vulnerabilities")?.as_object()?;

    let mut critical: usize = 0;
    let mut high: usize = 0;
    let mut moderate: usize = 0;
    let mut low: usize = 0;
    let mut details: Vec<String> = Vec::new();
    // Whether each item of `via` is in the details, or in the entry of its package.
    let mut knows_each_item = true;

    for (name, vuln) in vulns {
        let severity = vuln
            .get("severity")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown");

        match severity {
            "critical" => critical += 1,
            "high" => high += 1,
            "moderate" => moderate += 1,
            "low" => low += 1,
            _ => {}
        }

        // One line for each advisory of the package. A package without its own
        // advisory names the vulnerable packages that it depends on.
        let via = vuln.get("via").and_then(serde_json::Value::as_array);
        let mut advisories = Vec::new();
        let mut packages = Vec::new();
        for item in via.into_iter().flatten() {
            if let Some(line) = advisory_line(name, item) {
                advisories.push(line);
            } else if let Some(package) = item.as_str() {
                // The entry of that package tells its advisories.
                knows_each_item &= vulns.contains_key(package);
                packages.push(package);
            } else {
                knows_each_item = false;
            }
        }
        if advisories.is_empty() {
            knows_each_item &= !packages.is_empty();
            let title = if packages.is_empty() {
                "unknown".to_string()
            } else {
                format!("via {}", packages.join(", "))
            };
            advisories.push(format!("unknown {name}: {title} ({severity})"));
        }
        details.extend(advisories);
    }

    // npm counts packages, not advisories. A package with an unknown severity is
    // in no bucket, but it counts.
    let total = vulns.len();
    let reported = value
        .pointer("/metadata/vulnerabilities/total")
        .and_then(serde_json::Value::as_u64);
    let complete = knows_each_item
        && reported == Some(total as u64)
        && knows_fields(
            &value,
            &["auditReportVersion", "vulnerabilities", "metadata"],
        );

    let result = PkgResult::new(
        "npm".to_string(),
        PkgOperation::Audit {
            critical,
            high,
            moderate,
            low,
            total,
        },
        true,
        details,
    );
    Some(result.complete_if(complete))
}

fn try_parse_audit_regex(text: &str) -> Option<PkgResult> {
    // Match "N vulnerabilities (N critical, N high, N moderate, N low)"
    if let Some(caps) = RE_NPM_VULNS.captures(text) {
        let total = caps[1].parse::<usize>().unwrap_or(0);
        let breakdown = &caps[2];

        let mut critical: usize = 0;
        let mut high: usize = 0;
        let mut moderate: usize = 0;
        let mut low: usize = 0;

        for cap in RE_NPM_VULN_COUNT.captures_iter(breakdown) {
            let count = cap[1].parse::<usize>().unwrap_or(0);
            match &cap[2] {
                "critical" => critical = count,
                "high" => high = count,
                "moderate" => moderate = count,
                "low" => low = count,
                _ => {}
            }
        }

        return Some(PkgResult::new(
            "npm".to_string(),
            PkgOperation::Audit {
                critical,
                high,
                moderate,
                low,
                total,
            },
            true,
            vec![],
        ));
    }

    // Match "found 0 vulnerabilities"
    if text.contains("found 0 vulnerabilities") || text.contains("0 vulnerabilities") {
        return Some(PkgResult::new(
            "npm".to_string(),
            PkgOperation::Audit {
                critical: 0,
                high: 0,
                moderate: 0,
                low: 0,
                total: 0,
            },
            true,
            vec![],
        ));
    }

    None
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::test_utils::load_fixture;

    // ========================================================================
    // npm audit: JSON
    // ========================================================================

    #[test]
    fn test_audit_json_parse() {
        let input = load_fixture("pkg", "npm_audit.json");
        let result = try_parse_audit_json(&input);
        assert!(result.is_some());
        let result = result.unwrap();
        let display = format!("{result}");
        assert!(display.contains("npm audit"));
        assert!(display.contains("critical: 1"));
        assert!(display.contains("high: 1"));
        assert!(display.contains("moderate: 1"));
        assert!(display.contains("total: 3"));
        // Detail format is now "{id} {name}: {title} ({severity})"
        assert!(
            display.contains("lodash")
                && display.contains("Prototype Pollution")
                && display.contains("high")
        );
    }

    #[test]
    fn test_audit_json_clean() {
        let input = load_fixture("pkg", "npm_audit_clean.json");
        let result = try_parse_audit_json(&input);
        assert!(result.is_some());
        let result = result.unwrap();
        let display = format!("{result}");
        assert!(display.contains("total: 0"));
    }

    /// The report of npm for the packages in `vulnerabilities`.
    fn audit(vulnerabilities: &serde_json::Value) -> PkgResult {
        let total = vulnerabilities.as_object().unwrap().len();
        let report = serde_json::json!({
            "auditReportVersion": 2,
            "vulnerabilities": vulnerabilities,
            "metadata": {"vulnerabilities": {"total": total}},
        });
        try_parse_audit_json(&report.to_string()).unwrap()
    }

    #[test]
    fn test_audit_json_shows_each_advisory_with_its_own_severity() {
        let result = audit(&serde_json::json!({
            "express": {"severity": "critical", "via": ["qs", "send"]},
            "qs": {"severity": "critical", "via": [
                {"title": "Slow", "severity": "low", "source": 7},
                "send",
                {"title": "Pollution", "severity": "critical",
                 "url": "https://github.com/advisories/GHSA-jf85-cpcp-j695"},
            ]},
            "send": {"severity": "high", "via": [{"title": "XSS", "severity": "high"}]},
        }));
        assert_eq!(
            result.to_string(),
            "npm audit critical: 2 high: 1 moderate: 0 low: 0 total: 3\n \
             unknown express: via qs, send (critical)\n \
             NPM-7 qs: Slow (low)\n \
             GHSA-jf85-cpcp-j695 qs: Pollution (critical)\n \
             unknown send: XSS (high)"
        );
        assert!(result.is_complete());
    }

    #[test]
    fn test_audit_json_with_an_unknown_item_is_not_complete() {
        let advisory = serde_json::json!({"title": "Slow", "severity": "low"});
        for via in [
            serde_json::json!([advisory, {"severity": "low"}]),
            serde_json::json!([advisory, {"title": "", "severity": "low"}]),
            serde_json::json!([advisory, 7]),
            // No entry tells the advisory of this package.
            serde_json::json!([advisory, "send"]),
            serde_json::json!(["send"]),
            serde_json::json!([]),
            serde_json::Value::Null,
        ] {
            let result = audit(&serde_json::json!({"qs": {"severity": "low", "via": via}}));
            assert!(!result.is_complete(), "{via}");
            assert!(result.to_string().contains(" qs: "), "{result}");
        }
    }

    // ========================================================================
    // npm audit: Regex
    // ========================================================================

    #[test]
    fn test_audit_regex_vulns() {
        let text = "3 vulnerabilities (1 critical, 1 high, 1 moderate)";
        let result = try_parse_audit_regex(text);
        assert!(result.is_some());
        let result = result.unwrap();
        let display = format!("{result}");
        assert!(display.contains("total: 3"));
        assert!(display.contains("critical: 1"));
    }

    #[test]
    fn test_audit_regex_clean() {
        let text = "found 0 vulnerabilities";
        let result = try_parse_audit_regex(text);
        assert!(result.is_some());
        let result = result.unwrap();
        let display = format!("{result}");
        assert!(display.contains("total: 0"));
    }

    // ========================================================================
    // Advisory ID extraction tests (AD-PKG-18, 2026-04-11)
    // ========================================================================

    #[test]
    fn test_npm_audit_extracts_ghsa_from_url() {
        let input = load_fixture("pkg", "npm_audit_with_via_id.json");
        let result = try_parse_audit_json(&input).expect("must parse");
        let display = format!("{result}");
        assert!(
            display.contains("GHSA-abc1-def2-ghi3"),
            "must include GHSA ID extracted from URL: {display}"
        );
    }

    #[test]
    fn test_npm_audit_fallback_to_source_number() {
        let input = load_fixture("pkg", "npm_audit_with_via_id.json");
        let result = try_parse_audit_json(&input).expect("must parse");
        let display = format!("{result}");
        // minimist entry has no URL, only a numeric source → NPM-{source}
        assert!(
            display.contains("NPM-98765"),
            "must include NPM-{{source}} fallback for numeric source: {display}"
        );
    }
}
