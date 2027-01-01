//! The text for the sources of `skim stats`. Each source has its own line, and
//! no line adds the sources.

use std::io::{self, Write};

use super::{section_header, signed_tokens};
use crate::analytics::{
    BySource, LedgerTotals, OUTPUT_LIMIT_CHARS, PREVIEW_CHARS, PricingModel, SourceReport,
};
use crate::tokens;

const COL_SOURCE: usize = 17;
const COL_RUNS: usize = 9;
const COL_FULL: usize = 16;
const COL_AGENT: usize = 30;
const COL_AMOUNT: usize = 18;

fn count(n: impl TryInto<usize>) -> String {
    tokens::format_number(n.try_into().unwrap_or(usize::MAX))
}

pub(super) fn write_table(w: &mut dyn Write, report: &SourceReport) -> io::Result<()> {
    writeln!(w, "  Tokens that skim did not send, compared with:")?;
    writeln!(w)?;
    writeln!(
        w,
        "  {:<COL_SOURCE$}  {:>COL_RUNS$}  {:>COL_FULL$}  {:>COL_AGENT$}",
        "SOURCE", "RUNS", "THE FULL TEXT", "THE TEXT THE AGENT WOULD GET"
    )?;
    for (source, totals) in report.totals.each() {
        // No measured run is not a measured zero.
        let number = |tokens| match totals.runs {
            0 => "-".to_owned(),
            _ => signed_tokens(tokens),
        };
        writeln!(
            w,
            "  {:<COL_SOURCE$}  {:>COL_RUNS$}  {:>COL_FULL$}  {:>COL_AGENT$}",
            source.name(),
            count(totals.runs),
            number(totals.not_sent_full_text),
            number(totals.not_sent_agent_text),
        )?;
    }
    writeln!(w)?;
    writeln!(w, "  A negative number: skim sent more than that text.")?;
    writeln!(
        w,
        "  Above {} characters, the agent would get a preview of up to {}.",
        count(OUTPUT_LIMIT_CHARS),
        count(PREVIEW_CHARS)
    )?;
    writeln!(
        w,
        "  This is the limit of a shell command in Claude Code; its Read tool has another limit."
    )?;
    writeln!(w, "  For another caller, there is no limit.")?;
    if let Some(start) = &report.counted_from {
        write!(w, "  Both numbers are true from {} (UTC) on", start.date)?;
        match &start.skim_version {
            Some(version) => writeln!(w, ", with skim {version} or later.")?,
            None => writeln!(w, ".")?,
        }
    }
    write_other_rows(w, report)
}

fn write_other_rows(w: &mut dyn Write, report: &SourceReport) -> io::Result<()> {
    let sources = report.totals.each();
    if sources
        .iter()
        .all(|(_, totals)| totals.other_rows.rows == 0)
    {
        return Ok(());
    }
    writeln!(w)?;
    writeln!(
        w,
        "  Rows without the second number (older rows, or a text that skim did not measure):"
    )?;
    writeln!(w)?;
    writeln!(
        w,
        "  {:<COL_SOURCE$}  {:>COL_RUNS$}  {:>COL_FULL$}",
        "SOURCE", "ROWS", "THE FULL TEXT"
    )?;
    for (source, totals) in sources {
        let other = totals.other_rows;
        if other.rows > 0 {
            writeln!(
                w,
                "  {:<COL_SOURCE$}  {:>COL_RUNS$}  {:>COL_FULL$}",
                source.name(),
                count(other.rows),
                signed_tokens(other.not_sent_full_text),
            )?;
        }
    }
    Ok(())
}

/// One amount for each source, from the text that the agent would get.
pub(super) fn write_cost(
    w: &mut dyn Write,
    report: &SourceReport,
    custom: PricingModel,
) -> io::Result<()> {
    let sources = report.totals.each();
    writeln!(w, "{}", section_header("Cost Estimates"))?;
    writeln!(w)?;
    writeln!(
        w,
        "  Price of the tokens that skim did not send, compared with the text the agent would get."
    )?;
    writeln!(w)?;
    write!(w, "  {:<10} {:>11}", "TIER", "PRICE")?;
    for (source, _) in sources {
        write!(w, "  {:>COL_AMOUNT$}", source.name().to_uppercase())?;
    }
    writeln!(w)?;
    let custom = (custom.tier_name == "Custom").then_some(custom);
    for tier in PricingModel::all_tiers().into_iter().chain(custom) {
        write!(
            w,
            "  {:<10} ${:>5.2}/MTok",
            tier.tier_name, tier.input_cost_per_mtok
        )?;
        for (_, totals) in sources {
            let amount = match totals.runs {
                0 => "-".to_owned(),
                _ => signed_cost(tier, totals.not_sent_agent_text),
            };
            write!(w, "  {amount:>COL_AMOUNT$}")?;
        }
        writeln!(w)?;
    }
    writeln!(w)
}

fn signed_cost(tier: PricingModel, tokens: i128) -> String {
    let size = u64::try_from(tokens.unsigned_abs()).unwrap_or(u64::MAX);
    let amount = format!("${:.2}", tier.estimate_savings(size));
    let sign = if tokens < 0 && amount != "$0.00" {
        "-"
    } else {
        ""
    };
    format!("{sign}{amount}")
}

/// One line for each source, in place of a net over all of them.
pub(super) fn write_ledger_nets(
    w: &mut dyn Write,
    by_source: &BySource<LedgerTotals>,
) -> io::Result<()> {
    writeln!(
        w,
        "Tokens not sent, compared with the full text or with the lines that a read asked for:"
    )?;
    for (source, totals) in by_source.each() {
        if totals.rows == 0 {
            writeln!(w, "  {}: no rows", source.name())?;
            continue;
        }
        write!(
            w,
            "  {}: {}; rows: {} ({} expansions",
            source.name(),
            net_text(totals),
            totals.rows,
            totals.expansions,
        )?;
        if totals.passthrough_eligible_rows > 0 {
            let rate =
                100.0 * totals.passthrough_rows as f64 / totals.passthrough_eligible_rows as f64;
            write!(
                w,
                "; {} of {} eligible passthrough, {rate:.1}%",
                totals.passthrough_rows, totals.passthrough_eligible_rows
            )?;
        }
        writeln!(w, ")")?;
    }
    Ok(())
}

/// The net of rows that all have one source.
pub(super) fn net_text(totals: &LedgerTotals) -> String {
    format!(
        "{} not sent ({} left out, {} added)",
        signed_tokens(totals.net_tokens()),
        count(totals.tokens_saved),
        count(totals.tokens_lost)
    )
}

/// The net of one project or session, apart for each source with rows.
pub(super) fn nets_text(totals: &LedgerTotals) -> String {
    let parts: Vec<_> = totals
        .net_by_source
        .each()
        .into_iter()
        .filter(|(_, net)| net.rows > 0)
        .map(|(source, net)| {
            format!(
                "{} {} not sent",
                source.name().to_lowercase(),
                signed_tokens(net.net_tokens)
            )
        })
        .collect();
    parts.join("; ")
}
