//! AST-aware diff pipeline (#103).
//!
//! Parses unified diff output, overlays changed line ranges on tree-sitter
//! ASTs, and renders changed nodes in a hunk-scoped view (breadcrumb +
//! hunk lines) with standard `+`/`-` markers.

mod ast;
mod parse;
mod render;
mod source;
pub(super) mod types;

// Re-export for show.rs (sibling of diff/ within cmd/git/).
// AD-GIT-6: Raising visibility to pub(in crate::cmd::git) enables show.rs to
// reuse the diff pipeline without duplicating parsing or rendering logic.
pub(in crate::cmd::git) use parse::{Coverage, diff_coverage, parse_unified_diff};
pub(in crate::cmd::git) use render::render_diff_file;

use std::collections::HashMap;
use std::process::ExitCode;

use rayon::prelude::*;

use crate::cmd::execution as exec;
use crate::cmd::{OutputFormat, extract_output_format};
use crate::output::canonical::{DiffFileEntry, DiffResult};
use crate::output::fidelity::Completeness;
use crate::runner::CommandRunner;

use super::finalize_git_output_owned;

/// Maximum file size for AST processing (100 KB). Larger files fall back
/// to raw diff hunks.
const MAX_AST_FILE_SIZE: usize = 100 * 1024;

/// Maximum number of files processed through the AST pipeline. Files beyond
/// this limit fall back to raw diff hunks to keep diff rendering bounded.
/// Exposed `pub(in crate::cmd::git)` so `show.rs` (sibling module) can reuse the limit.
pub(in crate::cmd::git) const MAX_AST_FILE_COUNT: usize = 200;

/// Minimum file count to engage rayon parallelism. Below this, thread pool
/// scheduling overhead exceeds the per-file render cost.
/// Exposed to `show.rs` so `render_show_diff` can mirror the same dispatch
/// threshold rather than hard-coding a separate constant.
pub(in crate::cmd::git) const PARALLEL_THRESHOLD: usize = 5;

/// Controls how unchanged AST nodes are rendered alongside changed nodes.
///
/// - `Default`: Only changed nodes are shown (no unchanged context).
/// - `Structure`: Unchanged nodes are shown as signatures (`{...}`).
/// - `Full`: Unchanged nodes are shown in full.
///
/// DESIGN NOTE (AD-GIT-6): visibility widened to `pub(in crate::cmd::git)` so that
/// `show.rs` can specify the render mode when reusing `render_diff_file`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::cmd::git) enum DiffMode {
    /// Only changed AST nodes with `+`/`-` markers.
    Default,
    /// Changed nodes + unchanged nodes rendered as signatures.
    Structure,
    /// Changed nodes + unchanged nodes shown in full.
    Full,
}

/// Extract `--mode <value>` or `--mode=<value>` from args.
///
/// Returns `(filtered_args, DiffMode)` where `filtered_args` has the mode
/// flag removed so it is not passed to git.
///
/// Returns an error if the mode value is not one of the recognized values.
fn extract_diff_mode(args: &[String]) -> anyhow::Result<(Vec<String>, DiffMode)> {
    let mut filtered: Vec<String> = Vec::with_capacity(args.len());
    let mut mode = DiffMode::Default;
    let mut skip_next = false;

    for (i, arg) in args.iter().enumerate() {
        if skip_next {
            skip_next = false;
            continue;
        }

        if arg == "--mode" {
            if let Some(val) = args.get(i + 1) {
                mode = parse_diff_mode_value(val)?;
                skip_next = true;
            } else {
                return Err(anyhow::anyhow!(
                    "{arg} requires a value\nValid modes: structure, full (default: changed-only)"
                ));
            }
            continue;
        }

        if let Some(val) = arg.strip_prefix("--mode=") {
            mode = parse_diff_mode_value(val)?;
            continue;
        }

        filtered.push(arg.clone());
    }

    Ok((filtered, mode))
}

/// Parse a mode value string into a DiffMode.
///
/// Returns an error for unrecognized mode values with a helpful message.
fn parse_diff_mode_value(val: &str) -> Result<DiffMode, anyhow::Error> {
    match val {
        "structure" | "signatures" => Ok(DiffMode::Structure),
        "full" => Ok(DiffMode::Full),
        _ => Err(anyhow::anyhow!(
            "unknown diff mode: '{val}'\nValid modes: structure, full (default: changed-only)"
        )),
    }
}

/// Print help for `skim git diff`.
fn print_diff_help() {
    println!("skim git diff \u{2014} AST-aware diff compression");
    println!();
    println!("USAGE:");
    println!("    skim git diff [OPTIONS] [<commit>..] [-- <path>...]");
    println!();
    println!("SKIM OPTIONS:");
    println!("    --mode <MODE>    Diff rendering mode (no short flag; -m conflicts with git):");
    println!("                       (default)    Hunk-scoped view (breadcrumb + changed lines)");
    println!("                       structure    + unchanged functions as signatures");
    println!("                       full         Entire files with change markers");
    println!("                     Skim prints a view only if it is smaller than git's own");
    println!("                     diff. Otherwise it prints git's diff unchanged.");
    println!("    --json           Machine-readable JSON output");
    println!("    --show-stats     Show token savings statistics");
    println!();
    println!("LINE NUMBERS:");
    println!("    One number column, two coordinate spaces.  The prefix says which:");
    println!("        -<n>   old-file line n   (removed)");
    println!("        +<n>   new-file line n   (added)");
    println!("         <n>   new-file line n   (context)");
    println!("        ~      no line number    (AST breadcrumb)");
    println!("    The column therefore repeats, and runs backward across a -/+");
    println!("    boundary: that is the two axes interleaving, not a misnumbering.");
    println!("    A second column is not emitted -- it needs 76 B where the measured");
    println!("    raw-diff margin is 68 B or less (ADR-003) -- and the @@ header is");
    println!("    withheld on single-hunk files, so there the prefix is the only cue.");
    println!("    The raw-hunk view (no parser, a file over 100 KB, or an AST fallback)");
    println!("    keeps the function or type that git names after @@, also on a");
    println!("    single-hunk file.");
    println!();
    println!("GIT OPTIONS:");
    println!("    --staged, --cached    Diff staged changes");
    println!("    Machine-contract flags serve git's own bytes verbatim, with no AST");
    println!("    processing, ahead of the net-savings guard (ADR-022):");
    println!("      --stat --shortstat --numstat --name-only --name-status --raw");
    println!("      --check --porcelain --null -z --quiet -q --exit-code --graph");
    println!("      --format --pretty");
    println!();
    println!("EXAMPLES:");
    println!("    skim git diff                    Working tree changes");
    println!("    skim git diff --staged           Staged changes");
    println!("    skim git diff HEAD~3             Last 3 commits");
    println!("    skim git diff main..feature      Branch comparison");
    println!("    skim git diff --mode structure   With context signatures");
    println!("    skim git diff --json             JSON output");
}

/// Handle a non-zero `git diff` exit: print stderr/stdout, record analytics,
/// and return the mapped exit code.
///
/// Extracted from `run_diff` to keep the happy path readable.
fn handle_error_exit(
    stdout: String,
    stderr: String,
    exit_code: Option<i32>,
    label: String,
    show_stats: bool,
    rec: crate::analytics::RecordingContext<'_>,
    duration: std::time::Duration,
) -> anyhow::Result<ExitCode> {
    if !stderr.is_empty() && exec::write_to_stderr(&stderr)? == exec::StdoutStatus::PipeClosed {
        return Ok(exec::pipe_closed_exit());
    }
    if !stdout.is_empty() && exec::write_to_stdout(&stdout)? == exec::StdoutStatus::PipeClosed {
        return Ok(exec::pipe_closed_exit());
    }
    // Record analytics even on non-zero exit so the DB reflects failed
    // invocations (PF-018 resolution: move stdout instead of cloning).
    super::finalize_git_output_passthrough(
        stdout,
        label,
        show_stats,
        rec.with_tier("passthrough"),
        duration,
    );
    Ok(ExitCode::from(exec::exit_code_from_status(exit_code)))
}

/// Render a non-empty list of parsed file diffs into the requested output format.
///
/// Handles parallel vs. sequential dispatch, JSON vs. text output, and prints
/// the result to stdout.  Returns the rendered string for analytics recording,
/// plus whether the reader was still attached — only the JSON arm writes here,
/// and a departed reader must stop the run rather than panic the process.
///
/// Extracted from `run_diff` to keep the happy-path readable.
fn render_and_format<'a>(
    file_diffs: Vec<types::FileDiff<'a>>,
    global_flags: &[String],
    git_args: &[String],
    diff_mode: DiffMode,
    output_format: OutputFormat,
    coverage: Coverage,
) -> anyhow::Result<(String, exec::StdoutStatus)> {
    let render_one = |i: usize, file_diff: &types::FileDiff<'_>| {
        let skip_ast = i >= MAX_AST_FILE_COUNT;
        let rendered = render_diff_file(
            file_diff,
            global_flags,
            git_args,
            diff_mode,
            skip_ast,
            false,
        );
        // D3 (issue #510): carry raw hunk content so --json consumers get the
        // full patch body.  Each hunk header is rebuilt from the parsed fields
        // (old/new start + count) by `render::hunk_header` — the crate's single
        // spelling of that line, shared with both text hunk walks — and the
        // original patch lines are appended verbatim.
        //
        // This is what lets the emit site below declare
        // [`Completeness::Reencoded`] — all hunk content is faithfully carried
        // in a different encoding, so ADR-011 class-1 disclosure is not owed.
        let patch = {
            use std::fmt::Write as _;
            let mut buf = String::new();
            for hunk in &file_diff.hunks {
                let _ = writeln!(buf, "{}", render::hunk_header(hunk, render::Section::Keep));
                for line in &hunk.patch_lines {
                    buf.push_str(line);
                    buf.push('\n');
                }
            }
            if buf.is_empty() { None } else { Some(buf) }
        };
        let entry = DiffFileEntry {
            path: file_diff.path.clone(),
            status: file_diff.status.clone(),
            changed_regions: file_diff.hunks.len(),
            patch,
        };
        (rendered, entry)
    };

    let rendered_files: Vec<(String, DiffFileEntry)> = if file_diffs.len() >= PARALLEL_THRESHOLD {
        file_diffs
            .par_iter()
            .enumerate()
            .map(|(i, file_diff)| render_one(i, file_diff))
            .collect()
    } else {
        file_diffs
            .iter()
            .enumerate()
            .map(|(i, file_diff)| render_one(i, file_diff))
            .collect()
    };

    let mut rendered_output = String::new();
    let mut diff_file_entries: Vec<DiffFileEntry> = Vec::with_capacity(rendered_files.len());
    for (rendered, entry) in rendered_files {
        rendered_output.push_str(&rendered);
        diff_file_entries.push(entry);
    }

    let result = DiffResult::new(diff_file_entries, rendered_output);

    let out = match output_format {
        OutputFormat::Json => {
            let json = serde_json::to_string_pretty(&result)
                .map_err(|e| anyhow::anyhow!("failed to serialize diff result: {e}"))?;
            // ADR-011 / D1 declaration — derived, not hard-coded.
            //
            // When every file entry carries a `patch` body (`DiffFileEntry::patch`
            // is `Some`), all hunk content is faithfully re-encoded and no
            // disclosure is owed (`Reencoded`).
            //
            // Binary files, 100%-similarity renames, and `old mode`/`new mode`-only
            // changes produce no `@@` hunks, so `patch` is `None` — that IS a real
            // information drop (git's "Binary files … differ" or the mode lines
            // are silently absent from the JSON) and requires an ADR-011 class-1
            // disclosure (`Lossy`).
            let whole =
                coverage == Coverage::Full && result.files.iter().all(|f| f.patch.is_some());
            let completeness = if whole {
                Completeness::Reencoded
            } else {
                Completeness::Lossy
            };
            let status = exec::emit_json_envelope(
                &json,
                completeness,
                "git",
                None,
                exec::LineTermination::Newline,
            )?;
            return Ok((json, status));
        }
        OutputFormat::Text => {
            // Text: return without printing here.
            // run_diff applies the ADR-001 guardrail after the file_diffs borrow
            // ends, then prints the final output (which may be raw if guardrail
            // fires) and records what was actually printed.
            result.into_rendered()
        }
    };

    Ok((out, exec::StdoutStatus::Written))
}

/// Name the parts that the short patch view does not carry verbatim.
pub(super) fn patch_view_notice(
    tool: &str,
    raw: &str,
    view: &str,
    short_commit_hash: bool,
) -> Option<String> {
    const HEADERS: [(&str, &str); 3] = [
        ("index ", "index lines"),
        ("@@ ", "original hunk headers"),
        ("similarity index ", "similarity lines"),
    ];
    let header_kind = |line: &str| {
        HEADERS
            .iter()
            .position(|(prefix, _)| line.starts_with(prefix))
    };
    // Count copies: an identical header in another file does not replace it.
    let mut kept = HashMap::<&str, usize>::new();
    for line in view.lines().filter(|line| header_kind(line).is_some()) {
        *kept.entry(line).or_default() += 1;
    }
    let mut missing = [false; HEADERS.len()];
    for line in raw.lines() {
        if let Some(kind) = header_kind(line)
            && !missing[kind]
        {
            match kept.get_mut(line) {
                Some(count) if *count > 0 => *count -= 1,
                _ => missing[kind] = true,
            }
        }
    }
    let mut parts = Vec::new();
    if short_commit_hash {
        parts.push("full commit hash");
    }
    parts.extend(
        HEADERS
            .into_iter()
            .zip(missing)
            .filter_map(|((_, name), missing)| missing.then_some(name)),
    );
    let fields = match parts.as_slice() {
        ["full commit hash"] => "full commit hash is hidden".to_string(),
        [one] => format!("{one} are hidden"),
        parts => {
            let (last, first) = parts.split_last()?;
            format!("{} and {last} are hidden", first.join(", "))
        }
    };
    Some(format!(
        "[skim] git {tool}: {fields} — {}",
        crate::output::ELISION_HINT
    ))
}

/// Run `git diff` with AST-aware pipeline (#103).
///
/// Flag-aware passthrough lives one level up.  The stat family (`--stat`,
/// `--shortstat`, `--numstat`, `--name-only`, `--name-status`, `--check`) that
/// this function used to gate itself now sits in `super::MACHINE_CONTRACT_FLAGS`
/// alongside `--quiet` and `--exit-code`, so a `git diff` carrying any of them
/// never reaches here (ADR-022).  `--quiet` is the entry that closes `#576`:
/// its contract is the exit status, and the `No changes` line this function
/// writes to stderr on an empty diff is output the caller asked not to receive.
///
/// Supports:
/// - `--mode structure|full` to control context rendering
/// - `--json` for machine-readable output
///
/// Default: parses unified diff, overlays changed lines on tree-sitter AST,
/// renders changed nodes in hunk-scoped view (breadcrumb + changed lines) with `+`/`-` markers.
pub(super) fn run_diff(
    global_flags: &[String],
    args: &[String],
    show_stats: bool,
    rec: crate::analytics::RecordingContext<'_>,
) -> anyhow::Result<ExitCode> {
    if crate::cmd::wants_skim_help(args) {
        print_diff_help();
        return Ok(ExitCode::SUCCESS);
    }

    // Extract skim-specific flags before passing args to git
    let (args_no_mode, diff_mode) = extract_diff_mode(args)?;
    let (git_args, output_format) = extract_output_format(&args_no_mode);

    // Run `git diff --no-color [user args]` to get unified diff output
    let mut full_args: Vec<String> = global_flags.to_vec();
    full_args.extend(["diff".to_string(), "--no-color".to_string()]);
    full_args.extend_from_slice(&git_args);

    let runner = CommandRunner::new();
    let arg_refs: Vec<&str> = full_args.iter().map(String::as_str).collect();
    let output = runner.run("git", &arg_refs)?;

    if output.exit_code != Some(0) {
        let label = super::build_analytics_label("diff", args, show_stats, rec.enabled);
        return handle_error_exit(
            output.stdout,
            output.stderr,
            output.exit_code,
            label,
            show_stats,
            rec,
            output.duration,
        );
    }

    // The warnings of git show next to the view, and before it.
    if super::forward_stderr(&output.stderr)? == exec::StdoutStatus::PipeClosed {
        return Ok(exec::pipe_closed_exit());
    }

    let duration = output.duration;
    let raw_diff = output.stdout;
    let label = super::build_analytics_label("diff", args, show_stats, rec.enabled);

    // Handle empty diff — record zero-compression analytics so the DB stays
    // consistent with run_passthrough (which always records, even for no-op passes).
    if raw_diff.trim().is_empty() {
        // --json contract: stdout must always be valid JSON.  Git produced
        // nothing (e.g. `--dirstat` or `--summary` on a root-files-only range);
        // this is a successful parse of zero files, not an error.  Emit the
        // same DiffResult schema as the non-empty path (files_changed + files)
        // so consumers see a schema-consistent envelope regardless of whether
        // the diff is empty.  The `raw` field is absent because no synthesized
        // text belongs there — `raw` carries unparseable git output, and an
        // empty diff is not unparseable.  Reencoded: no information is dropped.
        match output_format {
            OutputFormat::Json => {
                let empty_result = DiffResult::new(vec![], String::new());
                let json = serde_json::to_string_pretty(&empty_result)
                    .map_err(|e| anyhow::anyhow!("failed to serialize empty diff result: {e}"))?;
                if exec::emit_json_envelope(
                    &json,
                    Completeness::Reencoded,
                    "git",
                    None,
                    exec::LineTermination::Newline,
                )? == exec::StdoutStatus::PipeClosed
                {
                    return Ok(exec::pipe_closed_exit());
                }
            }
            OutputFormat::Text => {
                eprintln!("No changes");
            }
        }
        // Move raw_diff: 1 allocation (clone) on the analytics path, 0 when
        // disabled (PF-018 resolution).
        super::finalize_git_output_passthrough(
            raw_diff,
            label,
            show_stats,
            rec.with_tier("full"),
            duration,
        );
        return Ok(ExitCode::SUCCESS);
    }

    // Parse unified diff, then render. The inner block ensures `file_diffs`
    // (which borrows `raw_diff`) is dropped before `raw_diff` is moved into
    // analytics below.
    let (result_str, render_status) = {
        let file_diffs = parse_unified_diff(&raw_diff);
        let coverage = diff_coverage(&raw_diff);
        // The view must not stand for a line that it does not know, such as the
        // conflict of a merge, and the text view not for a mode change.
        let serve_raw = file_diffs.is_empty()
            || coverage == Coverage::Unknown
            || (coverage == Coverage::Partial && output_format == OutputFormat::Text);

        if serve_raw {
            // This also covers a flag that gives output with no diff in it, such
            // as `--dirstat`.
            //
            // Drop file_diffs first so the borrow on raw_diff ends, then move it
            // into the output path and analytics (PF-018 resolution).
            drop(file_diffs);
            match output_format {
                OutputFormat::Json => {
                    // Emit a valid JSON envelope so --json callers always get
                    // parseable output regardless of which git flags were used.
                    // The raw text is embedded under "raw" — no information is
                    // dropped, so Reencoded is the correct declaration.
                    let json = {
                        let envelope = serde_json::json!({"files": [], "raw": &raw_diff});
                        serde_json::to_string_pretty(&envelope).map_err(|e| {
                            anyhow::anyhow!("failed to serialize empty-parse result: {e}")
                        })?
                    };
                    if exec::emit_json_envelope(
                        &json,
                        Completeness::Reencoded,
                        "git",
                        None,
                        exec::LineTermination::Newline,
                    )? == exec::StdoutStatus::PipeClosed
                    {
                        return Ok(exec::pipe_closed_exit());
                    }
                    super::finalize_git_output_passthrough(
                        raw_diff,
                        label,
                        show_stats,
                        rec.with_tier("passthrough"),
                        duration,
                    );
                }
                OutputFormat::Text => {
                    // Serve raw bytes verbatim so the caller sees what git
                    // actually produced (#317 compress-never-truncate).
                    if exec::write_to_stdout(&raw_diff)? == exec::StdoutStatus::PipeClosed {
                        return Ok(exec::pipe_closed_exit());
                    }
                    super::finalize_git_output_passthrough(
                        raw_diff,
                        label,
                        show_stats,
                        rec.with_tier("passthrough"),
                        duration,
                    );
                }
            }
            return Ok(ExitCode::SUCCESS);
        }

        render_and_format(
            file_diffs,
            global_flags,
            &git_args,
            diff_mode,
            output_format,
            coverage,
        )?
    }; // file_diffs dropped here, raw_diff is free to move

    // The JSON arm writes inside `render_and_format`; a closed reader there must
    // stop the run before the guardrail / analytics tail below.
    if render_status == exec::StdoutStatus::PipeClosed {
        return Ok(exec::pipe_closed_exit());
    }

    // ADR-001 guardrail (applies ADR-001: compress, never truncate).
    // Clone raw only when telemetry is needed (--show-stats or analytics enabled).
    // For JSON output, render_and_format already printed; guardrail is skipped.
    let raw_for_record = if show_stats || rec.enabled {
        raw_diff.clone()
    } else {
        String::new()
    };

    let (final_str, tier) = match output_format {
        OutputFormat::Text => {
            let notice = patch_view_notice("diff", &raw_diff, &result_str, false);
            let outcome = crate::output::guardrail::apply_to_stderr_with_notice(
                raw_diff,
                result_str,
                notice.as_deref(),
            )?;
            let triggered = outcome.was_triggered();
            if !triggered && let Some(notice) = notice {
                let _ = exec::write_line_to_stderr(&notice);
            }
            let s = outcome.into_output();
            if exec::write_to_stdout(&s)? == exec::StdoutStatus::PipeClosed {
                return Ok(exec::pipe_closed_exit());
            }
            (
                s,
                if triggered {
                    "passthrough"
                } else {
                    "compressed"
                },
            )
        }
        OutputFormat::Json => {
            // JSON was already printed inside render_and_format; raw_diff is no
            // longer needed.  Analytics uses raw_for_record (clone taken above).
            drop(raw_diff);
            (result_str, "full")
        }
    };

    finalize_git_output_owned(
        raw_for_record,
        final_str,
        label,
        show_stats,
        rec.with_tier(tier),
        duration,
    );

    Ok(ExitCode::SUCCESS)
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // ========================================================================
    // DiffMode extraction tests (Gap 1)
    // ========================================================================

    #[test]
    fn test_parse_diff_mode_extraction_structure() {
        let args: Vec<String> = vec!["--cached".into(), "--mode".into(), "structure".into()];
        let (filtered, mode) = extract_diff_mode(&args).unwrap();
        assert_eq!(mode, DiffMode::Structure);
        assert_eq!(filtered, vec!["--cached"]);
    }

    #[test]
    fn test_parse_diff_mode_extraction_full() {
        let args: Vec<String> = vec!["--mode=full".into(), "--cached".into()];
        let (filtered, mode) = extract_diff_mode(&args).unwrap();
        assert_eq!(mode, DiffMode::Full);
        assert_eq!(filtered, vec!["--cached"]);
    }

    #[test]
    fn test_parse_diff_mode_extraction_default() {
        let args: Vec<String> = vec!["--cached".into()];
        let (filtered, mode) = extract_diff_mode(&args).unwrap();
        assert_eq!(mode, DiffMode::Default);
        assert_eq!(filtered, vec!["--cached"]);
    }

    #[test]
    fn test_parse_diff_mode_short_m_not_consumed_as_mode() {
        // `-m` conflicts with git's own `-m` flag, so skim should NOT treat
        // it as `--mode`. Both `-m` and the next arg should pass through.
        let args: Vec<String> = vec!["-m".into(), "structure".into()];
        let (filtered, mode) = extract_diff_mode(&args).unwrap();
        assert_eq!(mode, DiffMode::Default);
        assert_eq!(filtered, vec!["-m", "structure"]);
    }

    #[test]
    fn test_parse_diff_mode_extraction_unknown_mode() {
        let args: Vec<String> = vec!["--mode".into(), "unknown".into()];
        let result = extract_diff_mode(&args);
        assert!(result.is_err());
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("unknown diff mode"),
            "expected 'unknown diff mode' in error, got: {err_msg}"
        );
    }

    #[test]
    fn test_parse_diff_mode_missing_value() {
        let args: Vec<String> = vec!["--mode".into()];
        let result = extract_diff_mode(&args);
        assert!(result.is_err(), "expected error when --mode has no value");
        let err_msg = result.unwrap_err().to_string();
        assert!(
            err_msg.contains("requires a value"),
            "expected 'requires a value' in error, got: {err_msg}"
        );
    }

    #[test]
    fn test_parse_diff_mode_short_m_passed_through_to_git() {
        // `-m` is a valid git flag, so it must NOT be consumed by skim.
        let args: Vec<String> = vec!["-m".into()];
        let (filtered, mode) = extract_diff_mode(&args).unwrap();
        assert_eq!(mode, DiffMode::Default);
        assert_eq!(filtered, vec!["-m"]);
    }

    // ========================================================================
    // Empty diff behavior documentation (#103 review batch-7)
    // ========================================================================

    /// Documents intentional behavior change in the AST-aware diff pipeline:
    /// when `git diff` produces no output, `run_diff` prints "No changes" to
    /// stderr and returns `ExitCode::SUCCESS`. This replaces the old
    /// `parse_diff_stat` behavior which returned `"no changes"` as a
    /// `GitResult.summary` on stdout.
    ///
    /// Rationale: stderr is the correct channel for status messages so that
    /// stdout remains clean for piping. The old behavior mixed status messages
    /// into the structured output.
    #[test]
    fn test_empty_diff_produces_no_stdout_output() {
        // parse_unified_diff on empty input produces no files
        let files = parse_unified_diff("");
        assert!(files.is_empty(), "empty diff should parse to zero files");

        // The behavior is: when file_diffs is empty, run_diff writes
        // "No changes" to stderr (not stdout) and returns SUCCESS.
        // This test documents that empty input never reaches the rendering
        // pipeline -- the `file_diffs.is_empty()` guard in run_diff catches it.
        let files_whitespace = parse_unified_diff("  \n\n  \n");
        assert!(
            files_whitespace.is_empty(),
            "whitespace-only diff should parse to zero files"
        );
    }
}
