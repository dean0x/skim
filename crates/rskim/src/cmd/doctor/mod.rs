//! `skim doctor` — installation health check and provenance report.
//!
//! Scans $PATH for all skim installations, checks hook state, guidance files,
//! wrapper dir, cache/analytics paths, and staleness vs. repository HEAD.
//!
//! Exit codes:
//!   0 = healthy (a verified copy of the running binary on PATH is advisory, and
//!       the npm script that starts the running binary is healthy)
//!   1 = drift (an unverified winner at another path, hook drift, or ≥1 commit behind HEAD)
//!
//! A hook that credibly declares dev mode (ADR-019 — `HOOK_DEV_MARKER` plus a
//! `ScriptIntegrity::Verified` manifest) narrows that second row: the
//! commit-equality gate is waived and a behind-HEAD count is demoted to an
//! advisory `⚠` that still prints, so those two conditions stop contributing to
//! exit 1. That demotion is clone-wide rather than per-agent — one agent's
//! declaration demotes the behind-HEAD verdict for the entire run; see
//! `HookSectionVerdict::any_dev_pinned` for the scope and why it is drawn
//! there. A version mismatch, an unpinned hook and a tampered or unreadable
//! script are drift regardless of mode; a binary-pin mismatch was already
//! advisory for every mode (ADR-014). Every hook line a credible declaration can
//! reach — advisory or drift — carries the literal `dev-pinned`, which is what
//! makes `skim doctor | grep dev-pinned` a usable one-line CI guard even when
//! the exit code is 1.

use std::path::{Path, PathBuf};
use std::process::{ExitCode, Stdio};
use std::time::Duration;

use crate::analytics::AnalyticsConfig;
use crate::cmd::integrity::same_file_contents;
use crate::cmd::search::legacy_cache::{
    LegacyFinding, LegacyReport, format_megabytes, legacy_index_report,
};
use crate::cmd::session::AgentKind;

/// Timeout for each bounded subprocess invocation.
const SUBPROCESS_TIMEOUT: Duration = Duration::from_secs(5);

// ============================================================================
// Public entry points
// ============================================================================

/// Run the `skim doctor` subcommand.
pub(crate) fn run(args: &[String], _analytics: &AnalyticsConfig) -> anyhow::Result<ExitCode> {
    if args.iter().any(|a| matches!(a.as_str(), "--help" | "-h")) {
        print_help();
        return Ok(ExitCode::SUCCESS);
    }

    let mut drift = false;

    let compiled_version = env!("CARGO_PKG_VERSION");
    let compiled_commit = option_env!("SKIM_GIT_COMMIT").unwrap_or("unknown");

    // 1. Running binary
    let running_path = crate::cmd::init::resolve_skim_binary().ok();
    println!("Running binary");
    match &running_path {
        Some(p) => println!(
            "  {} (v{compiled_version}, commit {compiled_commit})",
            p.display()
        ),
        None => println!("  (cannot determine running binary path)"),
    }
    println!();

    // 2. $PATH scan
    let path_entries = scan_path_for_skim(running_path.as_deref());
    let path_drift = print_path_section(&path_entries, compiled_version, compiled_commit);
    if path_drift {
        drift = true;
    }
    println!();

    // 3. Hooks
    let hooks = print_hook_section(compiled_version, compiled_commit)?;
    if hooks.drift {
        drift = true;
    }
    // Advisory only: old search git hooks never set the drift verdict.
    for note in old_search_hooks_notes(crate::cmd::init::old_search_hooks_finding().as_ref()) {
        println!("{note}");
    }
    println!();

    // 3b. Guidance files. Notes only: they never set the drift verdict.
    print_guidance_section();
    println!();

    // 4. Wrappers
    let wrapper_drift = print_wrapper_section();
    if wrapper_drift {
        drift = true;
    }
    println!();

    // 5. Cache & Analytics
    print_cache_section();
    println!();

    // 6. Staleness vs. repo HEAD
    //
    // Keyed on what the INSTALLED HOOKS declare (gathered in section 3), never on
    // a flag: `skim doctor` takes no `--dev`, so the installed state is the only
    // input it has. When no hook is dev-pinned this is `false` and the section
    // behaves exactly as it always has.
    let staleness_drift = print_staleness_section(compiled_commit, hooks.any_dev_pinned);
    if staleness_drift {
        drift = true;
    }
    println!();

    if drift {
        println!("Status: DRIFT DETECTED — exit 1");
        Ok(ExitCode::FAILURE)
    } else {
        println!("Status: HEALTHY — exit 0");
        Ok(ExitCode::SUCCESS)
    }
}

/// Build the clap `Command` definition for shell completions.
pub(super) fn command() -> clap::Command {
    clap::Command::new("doctor").about("Check skim installation health and report provenance drift")
}

// ============================================================================
// Running binary
// ============================================================================
// Canonical path of the running binary comes from `crate::cmd::init::resolve_skim_binary()`,
// the single shared derivation used by install, wrappers, hook pinning, and doctor.
// A local helper was previously duplicated here; it is now deleted (applies architecture-02).

// ============================================================================
// $PATH scan
// ============================================================================

struct PathEntry {
    path: PathBuf,
    version: Option<String>,
    commit: Option<String>,
    /// True when this path is the currently running binary.
    is_running: bool,
    /// True when this is the first (winning) entry on $PATH.
    wins: bool,
    /// Byte proof for a winner at a different path.
    matches_running_bytes: bool,
    /// A winner that is the npm script, and that script starts the running binary.
    starts_running: bool,
}

/// Scan $PATH directories for `skim` executables and return ordered entries.
///
/// Deduplicate by canonical path. Compare files only for a winner at a
/// different path. The renderer can then report the verdict without file I/O.
fn scan_path_for_skim(running_path: Option<&Path>) -> Vec<PathEntry> {
    let path_var = match std::env::var_os("PATH") {
        Some(p) => p,
        None => return Vec::new(),
    };

    let mut entries: Vec<PathEntry> = Vec::new();
    let mut winner_set = false;

    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join("skim");
        if !crate::runner::is_executable(&candidate) {
            continue;
        }

        // Canonicalize to resolve symlinks and normalise paths.
        let canonical = std::fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());

        // Skip duplicates (same canonical path already listed).
        let already_listed = entries.iter().any(|e| e.path == canonical);
        if already_listed {
            continue;
        }

        let is_running = running_path.is_some_and(|running| is_same_file(&canonical, running));

        let wins = !winner_set;
        if wins {
            winner_set = true;
        }

        let info = query_binary_info(&canonical);
        let matches_running_bytes =
            wins && !is_running && path_matches_running_bytes(&canonical, running_path);
        let starts_running = wins
            && !is_running
            && running_path
                .is_some_and(|running| crate::cmd::init::script_starts(&canonical, running));

        entries.push(PathEntry {
            path: canonical,
            version: info.version,
            commit: info.commit,
            is_running,
            wins,
            matches_running_bytes,
            starts_running,
        });
    }

    entries
}

/// The same path, or a hard link to the same file: `skim init` makes one in an npm folder.
fn is_same_file(candidate: &Path, running: &Path) -> bool {
    candidate == running
        || crate::file_id_at(candidate).is_some_and(|id| crate::file_id_at(running) == Some(id))
}

/// Without a known running path or a successful comparison, there is no proof.
fn path_matches_running_bytes(candidate: &Path, running_path: Option<&Path>) -> bool {
    running_path
        .is_some_and(|running| same_file_contents(candidate, running).is_ok_and(|same| same))
}

/// Combined binary info resolved in a single `--version` invocation.
struct BinaryInfo {
    version: Option<String>,
    commit: Option<String>,
}

/// Query version and commit from an arbitrary skim binary.
///
/// Strategy (single subprocess):
///   1. Invoke `--version`. Clap always outputs `skim X.Y.Z (COMMIT)\n`.
///      Parse both the version and the SHA from that single call.
///   2. If `--version` succeeded but produced no parenthetical (e.g. tarball/
///      crates.io builds baked without `SKIM_GIT_COMMIT`), fall back to `--commit`.
///      The `--commit` flag is hidden and was introduced in B4; old binaries reject
///      it, so a non-zero exit means "commit legitimately unknown".
///
/// This avoids spawning the child twice per PATH entry. Pre-B4 binaries that do
/// not support `--commit` still report the correct version+commit through
/// `--version` as long as they were built with `SKIM_GIT_COMMIT` set (i.e. any
/// git-based build, regardless of branch).
fn query_binary_info(path: &std::path::Path) -> BinaryInfo {
    // --- Step 1: --version (works on every skim binary) ---------------------
    let version_output = run_bounded(
        {
            let path = path.to_path_buf();
            move || {
                std::process::Command::new(&path)
                    .arg("--version")
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .output()
                    .ok()
            }
        },
        SUBPROCESS_TIMEOUT,
    )
    .flatten();

    let (version, commit_from_version) = match version_output {
        Some(ref o) if o.status.success() => {
            let text = String::from_utf8_lossy(&o.stdout);
            let v = parse_version_from_version_output(&text);
            let c = parse_commit_from_version_output(&text);
            (v, c)
        }
        _ => (None, None),
    };

    // --- Step 2: --commit fallback (B4+ binaries only) ----------------------
    // Only invoked when --version didn't yield a commit (e.g. tarball builds
    // that omit the parenthetical). Old binaries return non-zero → None.
    let commit = if commit_from_version.is_some() {
        commit_from_version
    } else {
        query_binary_commit_flag(path)
    };

    BinaryInfo { version, commit }
}

/// Parse version from clap `--version` output: `skim X.Y.Z (sha)\n`.
///
/// Strips the `skim ` prefix and takes everything before ` (` or end of line.
fn parse_version_from_version_output(text: &str) -> Option<String> {
    let after_name = text.trim().strip_prefix("skim ")?;
    let version = after_name.split(" (").next()?.trim().to_string();
    if version.is_empty() {
        None
    } else {
        Some(version)
    }
}

/// Parse the git SHA from clap `--version` output: `skim X.Y.Z (sha)\n`.
///
/// Returns `None` when no parenthetical is present (tarball/non-git builds).
/// Does not panic on malformed input; treats any unparseable text as `None`.
fn parse_commit_from_version_output(text: &str) -> Option<String> {
    let trimmed = text.trim();
    // Format: "skim X.Y.Z (sha)"
    let after_name = trimmed.strip_prefix("skim ")?;
    let paren_pos = after_name.find(" (")?;
    let rest = after_name.get(paren_pos + 2..)?;
    let sha = rest.strip_suffix(')')?;
    let sha = sha.trim();
    if sha.is_empty() {
        None
    } else {
        Some(sha.to_string())
    }
}

/// Query the git commit from an arbitrary skim binary via `--commit`.
///
/// `--commit` is a hidden early-exit flag added in B4: it prints the
/// compiled `SKIM_GIT_COMMIT` and exits 0. Old binaries without the flag
/// return non-zero; we treat that as "unknown commit".
///
/// Prefer `query_binary_info` which calls this only as a fallback after
/// `--version` yields no parenthetical.
fn query_binary_commit_flag(path: &std::path::Path) -> Option<String> {
    let output = run_bounded(
        {
            let path = path.to_path_buf();
            move || {
                std::process::Command::new(&path)
                    .arg("--commit")
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .output()
                    .ok()
            }
        },
        SUBPROCESS_TIMEOUT,
    )
    .flatten()?;

    if !output.status.success() {
        return None;
    }

    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    if text.is_empty() || text == "unknown" {
        None
    } else {
        Some(text)
    }
}

/// Print the $PATH section and return true if drift is detected.
///
/// A winner at a different path is advisory only with matching file bytes
/// and known version and commit values that match the running binary exactly.
/// The npm script that starts the running binary is healthy when its version
/// and commit are those of the running binary.
fn print_path_section(
    entries: &[PathEntry],
    compiled_version: &str,
    compiled_commit: &str,
) -> bool {
    println!("$PATH  ({} skim found)", entries.len());

    if entries.is_empty() {
        println!("  (no skim found on $PATH)");
        return false;
    }

    let mut drift = false;

    for entry in entries {
        let marker = if entry.wins { "→" } else { "  " };
        let version_str = entry.version.as_deref().unwrap_or("?");
        let commit_str = entry.commit.as_deref().unwrap_or("?");

        let mut tags = Vec::new();
        if entry.is_running {
            tags.push("[running]");
        }
        if entry.wins && !entry.is_running {
            if entry.matches_running_bytes
                && compiled_commit != "unknown"
                && entry.version.as_deref() == Some(compiled_version)
                && entry.commit.as_deref() == Some(compiled_commit)
            {
                tags.push("[⚠ same bytes as the running binary]");
            } else if entry.starts_running
                && entry.version.as_deref() == Some(compiled_version)
                && entry.commit.as_deref().unwrap_or("unknown") == compiled_commit
            {
                tags.push("[starts the running binary through Node]");
            } else {
                tags.push("[WINS — not the running binary]");
                drift = true;
            }
        }
        let tag = if tags.is_empty() {
            String::new()
        } else {
            format!("  {}", tags.join(" "))
        };

        println!(
            "  {} {}  v{}  commit {}{}",
            marker,
            entry.path.display(),
            version_str,
            commit_str,
            tag,
        );
    }

    drift
}

// ============================================================================
// Hooks
// ============================================================================

/// Compute the hook status line and drift verdict for one agent.
///
/// Returns `(is_drift, status_line)`.
///
/// The four [`crate::cmd::integrity::ScriptIntegrity`] states are checked
/// **before** any pin/currency branches so that the verdict is always derived
/// from the SHA-256 manifest (an independent artefact) rather than from the
/// hook script bytes themselves — which is what a tamper modifies (PF-016).
///
/// Design decisions:
/// - `Tampered`   → drift (`✗`), names the suppression coupling.
/// - `Unreadable` → drift (`✗`).
/// - `NoManifest` → advisory only (`⚠`), **not** drift — users who installed
///   before manifests existed have done nothing wrong and must not have their
///   `skim doctor` exit-0 broken (applies ADR-014 backward-compat intent).
/// - `Verified`   → fall through to existing pin/currency logic.
fn hook_status_line(
    facts: &crate::cmd::init::HookFacts,
    agent_cli_name: &str,
    compiled_version: &str,
    compiled_commit: &str,
) -> (bool, String) {
    use crate::cmd::integrity::ScriptIntegrity;

    if !facts.hook_installed {
        return (false, format!("  –  {agent_cli_name}  not installed"));
    }

    let hook_version = facts.hook_version.as_deref().unwrap_or("?");
    let hook_commit_str = facts.hook_commit.as_deref().unwrap_or("?");

    // Whether this install's dev declaration may be acted on — the same single
    // rule `skim init` and the staleness section route through, never a second
    // reading of the marker (PF-016).
    let dev_pinned =
        crate::cmd::hooks::honour_dev_declaration(facts.hook_mode, &facts.script_integrity);
    // Empty for every strict install, which is what keeps the lines below
    // byte-identical to what they were before dev mode existed. When non-empty it
    // carries BOTH commits: `commit {hook_commit_str}` earlier in the line is the
    // one the install froze, and this is the one the running binary was built
    // from — their distance is how old the dev install is, which is the whole
    // reason the commit field keeps its real value instead of a placeholder.
    let dev_note = if dev_pinned {
        format!("  dev-pinned (binary commit {compiled_commit})")
    } else {
        String::new()
    };

    // Gate on integrity first — verdict is derived from the manifest, not from
    // the hook bytes that a tamper would modify.
    //
    // `no_manifest_advisory` captures the advisory message for `NoManifest` so
    // the function can fall through to pin/currency checks and append the note
    // to whatever verdict those produce (rather than returning early and silently
    // skipping drift detection — Group 3 fix).
    let no_manifest_advisory: Option<String> = match facts.script_integrity {
        ScriptIntegrity::Tampered => {
            return (
                true,
                format!(
                    "  ✗ {agent_cli_name}  installed — script tampered (hash mismatch); \
                     note: a failed integrity check also silences drift detection on this \
                     agent's hook channel — run `skim init --agent {agent_cli_name}` to reinstall"
                ),
            );
        }
        ScriptIntegrity::Unreadable => {
            return (
                true,
                format!(
                    "  ✗ {agent_cli_name}  installed — hook script unreadable (cannot hash); \
                     run `skim init --agent {agent_cli_name}` to reinstall"
                ),
            );
        }
        ScriptIntegrity::NoManifest => {
            // Advisory only — a pre-manifest install is not tampering.
            // Not setting drift so that existing installations do not regress
            // to exit 1 just because they predate the manifest feature.
            //
            // Fall through to the pin/currency checks below rather than returning
            // early: an install without a manifest still needs drift detection for
            // the pin and version state (#471 / Group 3).  The advisory is appended
            // to whatever verdict those checks produce.
            Some(format!(
                "⚠ no integrity manifest (pre-manifest install); \
                 run `skim init --agent {agent_cli_name}` to add tamper detection"
            ))
        }
        ScriptIntegrity::Verified => {
            // Hash verified — fall through to pin/currency checks below.
            None
        }
    };

    // Helper: append the no-manifest advisory (if any) to a status line.
    let append_advisory = |msg: String| -> String {
        if let Some(ref note) = no_manifest_advisory {
            format!("{msg}\n     {note}")
        } else {
            msg
        }
    };

    // NoManifest / Verified: check pin format and currency.
    //
    // Both branches below interpolate `{dev_note}`, and the two integrity
    // branches above deliberately do not: `dev_pinned` is
    // `honour_dev_declaration`, which requires `Verified`, so under `Tampered`
    // and `Unreadable` the note is empty BY CONSTRUCTION and printing it there
    // would imply a state no input can reach. These two are the drift verdicts a
    // dev install can actually reach — a version mismatch is not waived by the
    // marker, and neither is an unpinned script — and they are exactly where the
    // `skim doctor | grep dev-pinned` guard would otherwise go silent: it would
    // miss the dev install at the one moment the exit code is 1.
    if !facts.hook_uses_pinned_binary {
        return (
            true,
            append_advisory(format!(
                "  ✗ {agent_cli_name}  installed (v{hook_version}){dev_note}  unpinned — \
                 run `skim init` to pin"
            )),
        );
    }

    // Hook script is stale (version or commit mismatch) → drift.
    if !facts.hook_is_current {
        let pin = facts.hook_binary_pin.as_deref().unwrap_or("?");
        let version_ok = facts.hook_version.as_deref() == Some(compiled_version);
        // With hook_uses_pinned_binary confirmed above, !hook_is_current means
        // either version or commit mismatches.  `version_ok` distinguishes them;
        // no separate commit_ok derivation needed (D4: derived from hook_is_current).
        let reason = if !version_ok {
            format!("version mismatch (hook: {hook_version}, binary: {compiled_version})")
        } else {
            // Pinned format confirmed + version matches → commit must differ.
            // Unreachable while `dev_pinned` holds: the waiver is precisely the
            // commit-equality gate (ADR-019), so a credible dev declaration that
            // reaches this branch reached it on the version term.
            format!("commit mismatch (hook: {hook_commit_str}, binary: {compiled_commit})")
        };
        return (
            true,
            append_advisory(format!(
                "  ✗ {agent_cli_name}  installed{dev_note}  pin: {pin}  [{reason}]  — \
                 run `skim init` to update"
            )),
        );
    }

    // Pin path differs from running binary — advisory only, not drift (C-1 fix: two-clone
    // scenario where version and commit match but the hook still points to the wrong clone).
    if !facts.pin_is_current {
        let pin = facts.hook_binary_pin.as_deref().unwrap_or("?");
        let running = crate::cmd::init::resolve_skim_binary()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| "?".to_string());
        return (
            false,
            append_advisory(format!(
                "  ⚠ {agent_cli_name}  installed (v{hook_version}, commit {hook_commit_str}){dev_note}  pin: {pin}  \
                 [binary pin mismatch (hook: {pin}, running: {running})] — \
                 run `skim init` to update"
            )),
        );
    }

    // Fully current (with or without manifest).
    //
    // A dev install lands here — the commit gate it waived is the one that would
    // otherwise have diverted it — and must NOT render as `✓`. The whole point of
    // a visible dev install is that it cannot masquerade as a clean one: the
    // waiver bought exit 0, not a clean bill of health. `⚠` plus the literal
    // `dev-pinned` is also what makes `skim doctor | grep dev-pinned` usable as a
    // one-line CI guard — which is why every branch a credible declaration can
    // reach carries the note, not just this one: the pin-mismatch branch (a
    // second clone), the unpinned branch, and the currency branch (a version
    // mismatch, which the marker does not waive and which exits 1). A guard that
    // goes quiet on the drift verdicts is a guard that answers "is this machine
    // on a dev pin?" wrongly at exactly the moment the answer matters.
    let pin = facts.hook_binary_pin.as_deref().unwrap_or("?");
    let glyph = if dev_pinned { "⚠" } else { "✓" };
    (
        false,
        append_advisory(format!(
            "  {glyph} {agent_cli_name}  installed (v{hook_version}, commit {hook_commit_str}){dev_note}  pin: {pin}"
        )),
    )
}

/// What the hooks section observed, for the sections that follow it.
struct HookSectionVerdict {
    /// True when at least one agent's hook contributes drift (exit 1).
    drift: bool,
    /// True when at least one INSTALLED hook credibly declares dev mode.
    ///
    /// "Credibly" is [`crate::cmd::hooks::honour_dev_declaration`]: the script
    /// must declare the marker AND its manifest must verify. This is what the
    /// staleness section keys off — `print_staleness_section` reads the compiled
    /// commit and nothing about the install, so without this it could not see a
    /// dev declaration at all.
    ///
    /// # Scope: clone-wide, not per-agent
    ///
    /// This is an OR across every supported agent, so ONE agent's dev pin demotes
    /// [`staleness_verdict`] for the WHOLE RUN — including for hooks belonging to
    /// other agents, and, on a machine that keeps parallel clones, for hooks
    /// pinned to a different binary than the one being asked. A dev pin in one
    /// clone's Cursor hook therefore silences the behind-HEAD signal that would
    /// otherwise cover another clone's Claude hook. Only this section is affected:
    /// [`hook_status_line`] is computed per agent, so each hook's own line still
    /// reports that hook's own verdict, and `skim doctor | grep dev-pinned` names
    /// exactly the agents that declare it.
    ///
    /// # Why it is not narrowed to the agent pinning the running binary
    ///
    /// Because the narrower rule would have to gate on
    /// `HookFacts::pin_is_current`, and that field is deliberately a
    /// display-without-gate signal (PF-015): ADR-014 holds binary provenance
    /// advisory, never enforcing, and the pin-mismatch branch of
    /// [`hook_status_line`] returns `⚠`/no-drift for exactly that reason.
    /// Gating an exit code on it would promote the one signal both decisions
    /// agreed to keep advisory. It would also flip a reachable state from exit 0
    /// to exit 1 — a hook dev-pinned from another clone while this checkout is
    /// behind HEAD — which is a contract change the demotion's own documentation
    /// (README, CLAUDE.md) does not describe. The behind-HEAD count is measured
    /// once, for the cwd repository, and is not a per-agent quantity to begin
    /// with, so there is no per-agent verdict for a narrowed rule to key off.
    any_dev_pinned: bool,
}

/// Print the hooks section and report what it observed.
fn print_hook_section(
    compiled_version: &str,
    compiled_commit: &str,
) -> anyhow::Result<HookSectionVerdict> {
    println!("Hooks");
    let mut verdict = HookSectionVerdict {
        drift: false,
        any_dev_pinned: false,
    };

    let env = crate::cmd::init::DetectionEnv::from_process();
    for &agent in AgentKind::all_supported() {
        let retired_paths = crate::cmd::init::retired_hook_paths(&env, agent);
        if !retired_paths.is_empty() {
            let paths = retired_paths
                .iter()
                .map(|path| crate::cmd::display_path(path))
                .collect::<Vec<_>>()
                .join(", ");
            let name = agent.cli_name();
            println!(
                "  ✗ {name}  old hook entry present in {paths}; run `skim init --agent {name}`"
            );
            verdict.drift = true;
            continue;
        }
        if agent == AgentKind::CodexCli && env.is_installed(agent).unwrap_or(false) {
            let guide = if !crate::cmd::init::has_global_guide(agent, &env) {
                "no guide in AGENTS.md; run `skim init --agent codex`"
            } else if crate::cmd::init::codex_override_note(false, &env).is_some() {
                "Codex does not read the guide, because AGENTS.override.md is not empty"
            } else {
                "works through the guide in AGENTS.md; no hook"
            };
            println!("  –  codex  ({guide})");
            continue;
        }
        let facts = match crate::cmd::init::hook_facts(agent) {
            Ok(f) => f,
            Err(e) => {
                // Detection failure is not itself drift — report and continue.
                println!("  –  {}  (detection error: {e})", agent.cli_name());
                continue;
            }
        };

        // A hook that is not registered never fires, so its script's declaration
        // governs nothing — the mode is only honoured for an install that is
        // actually wired up.
        if facts.hook_installed
            && crate::cmd::hooks::honour_dev_declaration(facts.hook_mode, &facts.script_integrity)
        {
            verdict.any_dev_pinned = true;
        }

        let (drift, line) =
            hook_status_line(&facts, agent.cli_name(), compiled_version, compiled_commit);
        if drift {
            verdict.drift = true;
        }
        println!("{line}");

        // Script path is only meaningful for installed hooks.
        if facts.hook_installed {
            println!("       script: {}", facts.hook_script_path.display());
        }
        if !facts.missing_hook_events.is_empty() {
            println!(
                "       note: no {} entry; run `skim init --agent {}` to add it",
                facts.missing_hook_events.join(", "),
                agent.cli_name()
            );
        }
        for note in foreign_post_hook_notes(&facts) {
            println!("{note}");
        }
    }

    Ok(verdict)
}

/// The advisory lines for old search git hooks. The list is empty when no hook
/// holds the block and every hook could be read.
///
/// Skim 2.x wrote a block into `post-commit`, `post-merge` and `post-checkout`.
/// The block now runs a command that exits 2. Notes only: they set neither the
/// drift verdict nor the exit code. `finding` is what the hooks of the repository
/// around the current folder hold.
///
/// The remedy is `skim init`, which removes the block while it installs for an
/// agent. With no agent installed it stops before it touches a hook, so the line
/// says so. `skim init --uninstall` also removes the block, but it takes skim out
/// of every agent, so the line names it only as the way to remove skim completely.
///
/// A hook that cannot be read gets its own line: whether it holds the block is
/// unknown, so doctor does not report it as clean.
fn old_search_hooks_notes(
    finding: Option<&crate::cmd::search::hooks::HooksFinding>,
) -> Vec<String> {
    let Some(finding) = finding else {
        return Vec::new();
    };
    let mut notes = Vec::new();
    if finding.block_found {
        // `{:?}` quotes control bytes that a repository-controlled path can hold.
        notes.push(format!(
            "  ⚠  Old search git hooks: found in {:?} — run skim init (it needs an installed agent; \
             with none it changes nothing). To remove skim completely, run skim init --uninstall",
            finding.dir
        ));
    }
    notes.extend(
        finding.unreadable.iter().map(|failure| {
            format!("  ⚠  Old search git hooks: {failure} — check the hook by hand")
        }),
    );
    notes
}

/// Advisory lines about `PostToolUse` hooks of other tools, for one agent.
///
/// Claude Code gives the model one `PostToolUse` result per Bash call, so another
/// hook that selects Bash can cancel skim's compressed view or lose its own
/// output. These lines are notes only: nothing here sets the drift verdict or the
/// exit code, the same treatment as the missing-entry note and the binary-pin
/// mismatch (ADR-014).
///
/// A settings file that could not be read gets its own line, so an unchecked file
/// never reads as a clean result. Hooks that the scan does not cover (plugin
/// hooks) are not reported.
fn foreign_post_hook_notes(facts: &crate::cmd::init::HookFacts) -> Vec<String> {
    // With no skim entry installed, another hook has nothing to compete with.
    if !facts.hook_installed {
        return Vec::new();
    }
    let scan = &facts.foreign_post_hooks;
    let mut notes: Vec<String> = scan
        .found
        .iter()
        .map(|hook| {
            format!(
                "       note: other PostToolUse hook can select Bash: {}",
                hook.describe()
            )
        })
        .collect();
    if !notes.is_empty() {
        notes.push(
            "       note: Claude Code uses one PostToolUse result per call; skim's may be dropped"
                .to_string(),
        );
    }
    notes.extend(scan.unreadable.iter().map(|path| {
        format!(
            "       note: could not read {}; its PostToolUse hooks are not checked",
            path.display()
        )
    }));
    notes
}

// ============================================================================
// Guidance
// ============================================================================

/// Print the Guidance section: one line for each file that holds a skim block,
/// with its state and the command that refreshes it.
///
/// Notes only. The section reads files and writes none, and it sets neither the
/// drift verdict nor the exit code. It prints for every agent, with or without a
/// hook (Codex and the guidance-only agents have none).
fn print_guidance_section() {
    println!("Guidance  (notes only; they never change the exit code)");
    let env = crate::cmd::session::DetectionEnv::from_process();
    let root = std::env::current_dir().ok();
    let mut facts = crate::cmd::init::guidance_report(&env, root.as_deref());
    mark_global_setups(&mut facts, &env);
    if let Some(path) = crate::cmd::init::old_crush_guidance_path(&env) {
        println!(
            "  Note: old Crush guidance in {}; run `skim init --agent crush`",
            crate::cmd::display_path(&path)
        );
    }
    if let Some(note) = crate::cmd::init::codex_override_note(false, &env) {
        println!("{note}");
    }
    for line in guidance_lines(&facts, env!("CARGO_PKG_VERSION"), root.is_some()) {
        println!("{line}");
    }
}

/// Mark each project file whose first agent takes no project install here, and
/// each global file whose only reader is an agent that is not installed. Then the
/// remedy is a command that fits.
fn mark_global_setups(
    facts: &mut [crate::cmd::init::GuidanceFact],
    env: &crate::cmd::session::DetectionEnv,
) {
    use crate::cmd::init::{FileScope, Reader, project_install_is_global};

    for fact in facts {
        if let (FileScope::Project, Some(&Reader::Agent(agent))) =
            (fact.scope, fact.readers.first())
            && project_install_is_global(agent, env)
        {
            fact.scope = FileScope::ProjectOfGlobalSetup;
        }
        if let (FileScope::Global, &[Reader::Agent(agent)]) = (fact.scope, &fact.readers[..])
            && !env.is_installed(agent).unwrap_or(true)
        {
            fact.scope = FileScope::GlobalOfAbsentAgent;
        }
    }
}

/// The lines of the Guidance section, one for each guidance file in `facts`.
///
/// `version` is the version of this binary. `project_checked` is `false` when the
/// project folder could not be read, so the project files were not looked at.
///
/// A marker and a path come from files, so both go through
/// [`crate::cmd::sanitize_for_display`] before they reach the terminal. A version
/// prints as a version only when the report found `digits.digits.digits` with an
/// optional ASCII tag; any other marker prints as "unrecognized".
fn guidance_lines(
    facts: &[crate::cmd::init::GuidanceFact],
    version: &str,
    project_checked: bool,
) -> Vec<String> {
    let mut lines: Vec<String> = facts
        .iter()
        .map(|fact| guidance_line(fact, version))
        .collect();
    if !project_checked {
        lines.push(
            "  ⚠  project files  not checked (could not read the current folder)".to_string(),
        );
    }
    if lines.is_empty() {
        lines.push("  –  no skim guidance found".to_string());
    }
    lines
}

/// The line for one guidance file.
fn guidance_line(fact: &crate::cmd::init::GuidanceFact, version: &str) -> String {
    use crate::cmd::init::{FileScope, GuidanceState, Marker};

    let readers = fact
        .readers
        .iter()
        .map(|reader| reader.name())
        .collect::<Vec<_>>()
        .join(", ");
    let path = crate::cmd::display_path(&fact.shown);
    let remedy = guidance_remedy(fact);
    let verb = match fact.scope {
        FileScope::ProjectOfGlobalSetup | FileScope::GlobalOfAbsentAgent => "remove",
        FileScope::Global | FileScope::Project => "replace",
    };
    let (glyph, detail) = match &fact.state {
        GuidanceState::Current if fact.scope == FileScope::GlobalOfAbsentAgent => (
            "⚠",
            format!("current (v{version}), but the agent is not installed — {remedy} to remove it"),
        ),
        GuidanceState::Current => ("✓", format!("current (v{version})")),
        GuidanceState::Stale {
            marker: Marker::Semver(found),
        } => (
            "⚠",
            format!(
                "stale (v{}, binary v{version}) — {remedy}",
                crate::cmd::sanitize_for_display(found)
            ),
        ),
        GuidanceState::Stale {
            marker: Marker::Unrecognized(text),
        } => (
            "⚠",
            format!(
                "unrecognized marker \"{}\" — {remedy}",
                crate::cmd::sanitize_for_display(text)
            ),
        ),
        GuidanceState::Changed => (
            "⚠",
            format!(
                "changed (v{version} marker, text differs from what this skim writes) \
                 — {remedy} to {verb} it; review the diff before a commit"
            ),
        ),
        GuidanceState::Broken => (
            "⚠",
            format!(
                "broken marker (skim-start without skim-end) — fix the markers by hand, then {remedy}"
            ),
        ),
        GuidanceState::NotChecked(why) => ("⚠", format!("not checked ({why})")),
    };
    format!("  {glyph} {readers}  {path}  {detail}")
}

/// The command that refreshes the file of `fact`, as a clause. For a project file
/// where the agent has only its global setup, the command removes the block.
///
/// It names the scope and, for an agent, `--agent`, so the command does not write
/// the hooks of every agent. A file read by several agents names the first. A
/// guidance-only agent has no `--agent` value, so its remedy is plain `skim init`.
fn guidance_remedy(fact: &crate::cmd::init::GuidanceFact) -> String {
    use crate::cmd::init::{FileScope, Reader};

    let agent = fact.readers.iter().find_map(|reader| match reader {
        Reader::Agent(agent) => Some(agent.cli_name()),
        Reader::Target(_) => None,
    });
    match (agent, fact.scope) {
        (None, _) => "run `skim init`".to_string(),
        (Some(agent), FileScope::Global) => format!("run `skim init --agent {agent}`"),
        (Some(agent), FileScope::GlobalOfAbsentAgent) => {
            format!("run `skim init --uninstall --agent {agent}`")
        }
        (Some(agent), FileScope::Project) => {
            format!("run `skim init --project --agent {agent}` in this folder")
        }
        (Some(agent), FileScope::ProjectOfGlobalSetup) => {
            format!("run `skim init --project --uninstall --agent {agent}` in this folder")
        }
    }
}

// ============================================================================
// Wrappers
// ============================================================================

/// Print the wrappers section and return `true` if any wrapper points at a
/// different binary than the one currently running (drift).
///
/// Each wrapper symlink's target is resolved with `read_link` and compared
/// against `resolve_skim_binary()` — the same canonical derivation the
/// installer uses, so the comparison is on equal footing.
///
/// Wrapper install/uninstall only ever touches symlinks whose target stem is
/// `"skim"` or `"rskim"`. This function reports but never modifies any file
/// (including foreign symlinks), preserving that invariant.
fn print_wrapper_section() -> bool {
    println!("Wrappers  (~/.skim/bin)");

    let wrappers_dir = match crate::cmd::skim_wrappers_dir() {
        Some(d) => d,
        None => {
            println!("  (cannot determine home directory)");
            return false;
        }
    };

    if !wrappers_dir.exists() {
        println!("  –  not installed  (run `skim init --wrappers` to install)");
        return false;
    }

    // Resolve the running binary once for comparison — reuses the shared
    // derivation so this and all install/doctor sites stay in sync.
    let running = crate::cmd::init::resolve_skim_binary().ok();

    let entries = match std::fs::read_dir(wrappers_dir) {
        Ok(rd) => rd,
        Err(e) => {
            println!("  (cannot read wrappers directory: {e})");
            return false;
        }
    };

    let mut symlink_count: usize = 0;
    let mut mismatch_count: usize = 0;

    // Circuit breaker: wrapper dir should never exceed ~2× the number of
    // wrapper targets (~59). An absurdly large directory is not our concern.
    const MAX_ENTRIES: usize = 256;
    let mut checked: usize = 0;

    for entry in entries.filter_map(|e| e.ok()) {
        checked += 1;
        if checked > MAX_ENTRIES {
            println!("  (wrapper directory has more than {MAX_ENTRIES} entries — truncating scan)");
            break;
        }

        // Use file_type() from the DirEntry directly — it reports the type of
        // the directory entry itself (i.e. "symlink"), not its target.
        // entry.metadata() would follow the symlink and return target metadata,
        // making is_symlink() always false for a one-level-deep symlink.
        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(_) => continue,
        };

        // Only inspect symlinks — plain files or directories are left alone.
        if !file_type.is_symlink() {
            continue;
        }

        symlink_count += 1;

        let link_path = entry.path();
        let target = match std::fs::read_link(&link_path) {
            Ok(t) => t,
            Err(e) => {
                println!("  ⚠  {}  (cannot read symlink: {e})", link_path.display());
                continue;
            }
        };

        // Classify the symlink target stem: only "skim"/"rskim" targets are
        // ours to care about. Foreign symlinks are reported but not penalised.
        let stem = target.file_stem().and_then(|s| s.to_str()).unwrap_or("");
        let is_skim_target = stem == "skim" || stem == "rskim";

        if !is_skim_target {
            println!(
                "  ⚠  {}  → {} (foreign symlink — not installed by skim)",
                link_path.display(),
                target.display()
            );
            continue;
        }

        // Compare the symlink's target against the running binary. Use the
        // canonical form of both sides so that Homebrew cellar symlinks,
        // cargo-install links, and /tmp → /private/tmp mappings all resolve
        // consistently. The comparison is advisory for path-only mismatches
        // (same binary, different path) but still contributes to drift so the
        // CI pre-flight (`skim doctor`) can catch wrong-clone scenarios via this
        // surface when pin mismatch was demoted to advisory.
        let target_canonical = std::fs::canonicalize(&target).unwrap_or(target.clone());
        let mismatch = match &running {
            Some(run) => target_canonical != *run,
            None => false, // cannot determine running binary — skip comparison
        };

        if mismatch {
            mismatch_count += 1;
            let run_display = running
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "?".to_string());
            println!(
                "  ✗  {}  → {}  [wrapper target mismatch (wrapper: {}, running: {})] — \
                 run `skim init --wrappers` to update",
                link_path.display(),
                target.display(),
                target_canonical.display(),
                run_display,
            );
        }
    }

    if mismatch_count == 0 {
        println!(
            "  ✓  {}  ({symlink_count} symlinks)",
            wrappers_dir.display()
        );
    }

    mismatch_count > 0
}

// ============================================================================
// Cache & Analytics
// ============================================================================

fn print_cache_section() {
    println!("Cache & Analytics");

    let cache_env = crate::cmd::hook_log::CacheEnv::from_process();
    match cache_env.resolve_cache_dir() {
        Some(ref dir) => println!("  Cache dir:    {}", dir.display()),
        None => println!("  Cache dir:    (unknown)"),
    }

    // Analytics DB: SKIM_ANALYTICS_DB takes precedence over SKIM_CACHE_DIR.
    let db_from_env = std::env::var("SKIM_ANALYTICS_DB")
        .ok()
        .filter(|s| !s.trim().is_empty());
    let db_path = db_from_env.as_deref().map(PathBuf::from).or_else(|| {
        cache_env
            .resolve_cache_dir()
            .map(|d| d.join("analytics.db"))
    });

    match db_path {
        Some(ref p) => {
            let exists_marker = if p.exists() {
                " (exists)"
            } else {
                " (not found)"
            };
            let source_marker = if db_from_env.is_some() {
                "  [SKIM_ANALYTICS_DB]"
            } else {
                ""
            };
            println!(
                "  Analytics DB: {}{exists_marker}{source_marker}",
                p.display()
            );
        }
        None => println!("  Analytics DB: (unknown)"),
    }

    // Advisory only: old index data never sets the drift verdict.
    if let Some(dir) = cache_env.resolve_cache_dir()
        && let Some(note) = old_search_index_note(legacy_index_report(&dir), &dir.join("search"))
    {
        println!("{note}");
    }
}

/// The advisory line for old search index data, or `None` when there is none.
///
/// `finding` is the result of `legacy_index_report`; `search_dir` is the folder
/// that holds the data. `skim --clear-cache` removes it. When a bound left
/// entries uninspected, the counts read "at least" and the line names each bound
/// with its exact count. The line gives the `skim --clear-cache` remedy only when
/// the report found old files: a run cannot remove what the report has not seen.
/// A folder that another user owns, or that could not be read, gets a line that
/// names the folder for a check by hand.
fn old_search_index_note(
    finding: Option<LegacyFinding>,
    search_dir: &std::path::Path,
) -> Option<String> {
    const HEAD: &str = "  ⚠  Old search index data:";
    let report = match finding? {
        LegacyFinding::Unreadable(kind) => {
            return Some(format!(
                "{HEAD} could not read {search_dir:?} ({kind}) — check the folder by hand"
            ));
        }
        LegacyFinding::Found(report) => report,
    };
    let LegacyReport {
        folders,
        bytes,
        foreign,
        skipped,
    } = report;
    let floor = if skipped.any() { "at least " } else { "" };
    let mut clauses = skipped.clauses();
    if foreign > 0 {
        clauses.push(format!(
            "{foreign} folders belong to another user and were not entered"
        ));
    }
    let detail = if clauses.is_empty() {
        String::new()
    } else {
        format!(" ({})", clauses.join("; "))
    };
    if folders == 0 {
        return Some(format!(
            "{HEAD} none found in {search_dir:?}{detail} — check the folder by hand"
        ));
    }
    let megabytes = format_megabytes(bytes);
    Some(format!(
        "{HEAD} {floor}{folders} folders, {floor}{megabytes} MB in {search_dir:?}{detail} — run skim --clear-cache"
    ))
}

// ============================================================================
// Staleness vs. repo HEAD
// ============================================================================

/// An unparseable `git rev-list --count` result is not evidence of being up to
/// date, so it is treated as at least one commit behind — preserving the
/// `unwrap_or(true)` this branch used before the verdict was extracted.
const UNPARSEABLE_COUNT_IS_BEHIND: u64 = 1;

/// Decide the glyph and drift contribution for a behind-HEAD count.
///
/// Pure, so the policy is testable without a git repository — the surrounding
/// section is four bounded subprocesses deep and cannot be unit-tested at all.
///
/// # Why dev mode demotes this to advisory
///
/// A behind-HEAD count is the one provenance signal whose own recommended remedy
/// cannot clear it: `cargo build --release` re-stamps the binary at the commit it
/// was built from, and HEAD moves again on the next commit, so for anyone
/// mid-feature the count is never zero and `skim doctor` is permanently red. That
/// is ADR-014's own rule — a provenance signal that cannot be repaired by the
/// command it recommends is worse than no signal — applied to the check that
/// breaks it. Demoted, not deleted: the line still prints the count, so the
/// information survives and only its exit-code authority is withdrawn.
///
/// `dev_mode` comes from what the INSTALLED HOOKS declare, never from a flag:
/// `skim doctor` has no `--dev` to read. When it is `false` every output of this
/// function is what the section printed before it existed.
fn staleness_verdict(commits_behind: u64, dev_mode: bool) -> (&'static str, bool) {
    match (commits_behind, dev_mode) {
        (0, _) => ("✓", false),
        (_, false) => ("✗", true),
        (_, true) => ("⚠", false),
    }
}

/// The parenthetical printed beside a non-zero behind-HEAD count.
///
/// Paired with [`staleness_verdict`] and extracted for the same reason: the
/// surrounding section is four bounded subprocesses deep, so the policy is only
/// testable once it is out of it.
///
/// # Why the dev arm does not name the rebuild
///
/// `cargo build --release` is the remedy that clears this count for a strict
/// install, and it is exactly the remedy a dev pin cannot use: the same argument
/// [`staleness_verdict`] demotes the glyph for — the binary re-stamps at the
/// commit it was built from and HEAD moves again on the next commit — also means
/// the rebuild cannot make the line go away for anyone mid-feature. Printing it
/// anyway would be an ineffective hatch advertised next to the signal it cannot
/// clear, which is the shape ADR-011 forbids for elision markers, one layer over.
/// The dev arm therefore states what the line IS (advisory) rather than offering
/// a command that does not close it.
fn behind_head_remedy(dev_mode: bool) -> &'static str {
    if dev_mode {
        "advisory only for a dev pin — the count returns on the next commit"
    } else {
        "rebuild: cargo build -p rskim --release"
    }
}

/// Print the staleness section and return true if drift is detected.
///
/// Staleness algorithm (B4):
///   1. Skip when `SKIM_GIT_COMMIT` is "unknown" (tarball/non-git build).
///   2. `git cat-file -e <sha>^{commit}` — if absent, the binary was built
///      from a different repository (not a behind-count).
///   3. `git rev-list <sha>..HEAD --count` — number of commits between the
///      compiled SHA and HEAD.
///
/// `dev_mode` demotes a non-zero count to an advisory (see [`staleness_verdict`]).
/// It is the only term this section takes from the install, and every earlier
/// gate — git present, inside a repo, SHA reachable — is evaluated before it,
/// so a dev-pinned hook changes nothing about which branch is reached.
///
/// Every git invocation is bounded by [`SUBPROCESS_TIMEOUT`].
fn print_staleness_section(compiled_commit: &str, dev_mode: bool) -> bool {
    println!("Staleness  (binary vs. repo HEAD)");

    if compiled_commit == "unknown" {
        println!("  –  commit not embedded (tarball/non-git build) — cannot check staleness");
        return false;
    }

    // Gate: git must be present.
    let git_ok = run_bounded(
        || {
            std::process::Command::new("git")
                .arg("--version")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        },
        SUBPROCESS_TIMEOUT,
    )
    .unwrap_or(false);

    if !git_ok {
        println!("  –  git not found on $PATH — cannot check staleness");
        return false;
    }

    // Gate: must be inside a git repository.
    let in_repo = run_bounded(
        || {
            std::process::Command::new("git")
                .args(["rev-parse", "--is-inside-work-tree"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .map(|s| s.success())
                .unwrap_or(false)
        },
        SUBPROCESS_TIMEOUT,
    )
    .unwrap_or(false);

    if !in_repo {
        println!(
            "  –  not inside a git repository — run `skim doctor` from the skim source directory"
        );
        return false;
    }

    // Critical: check object exists FIRST (B4 staleness algorithm).
    // `git cat-file -e <sha>^{commit}` exits 0 iff the object is a commit in this repo.
    // If it fails → binary was built from a different repository, not a count-behind case.
    let commit_exists = run_bounded(
        {
            let sha = compiled_commit.to_string();
            move || {
                let obj_ref = format!("{sha}^{{commit}}");
                std::process::Command::new("git")
                    .args(["cat-file", "-e", &obj_ref])
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status()
                    .map(|s| s.success())
                    .unwrap_or(false)
            }
        },
        SUBPROCESS_TIMEOUT,
    )
    .unwrap_or(false);

    if !commit_exists {
        println!(
            "  –  SHA {compiled_commit} not in this repo — \
             binary built from a different repository (not a staleness error)"
        );
        return false;
    }

    // Count commits between compiled SHA and HEAD.
    let count_str = run_bounded(
        {
            let sha = compiled_commit.to_string();
            move || {
                let range = format!("{sha}..HEAD");
                std::process::Command::new("git")
                    .args(["rev-list", &range, "--count"])
                    .stdin(Stdio::null())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .output()
                    .ok()
                    .filter(|o| o.status.success())
                    .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            }
        },
        SUBPROCESS_TIMEOUT,
    )
    .flatten();

    match count_str.as_deref() {
        Some(raw) => {
            // An empty result is `git rev-list` reporting nothing in the range.
            let behind = if raw.is_empty() {
                0
            } else {
                raw.parse::<u64>().unwrap_or(UNPARSEABLE_COUNT_IS_BEHIND)
            };
            let (glyph, drift) = staleness_verdict(behind, dev_mode);
            if behind == 0 {
                println!("  {glyph}  up to date  (commit {compiled_commit} is HEAD)");
            } else {
                // `raw`, not `behind`: an unparseable count must still be shown
                // verbatim rather than replaced by the fallback it was mapped to.
                let remedy = behind_head_remedy(dev_mode);
                println!("  {glyph}  {raw} commit(s) behind HEAD  ({remedy})");
            }
            drift
        }
        None => {
            println!("  –  could not determine staleness (git rev-list failed)");
            false
        }
    }
}

// ============================================================================
// Bounded subprocess helper
// ============================================================================

/// Run `f` in a background thread and wait at most `timeout` for the result.
///
/// Returns `None` when the timeout fires before `f` returns. The background
/// thread is abandoned (not killed) — acceptable for short-lived diagnostics.
///
/// This satisfies the reliability rule "every subprocess has an explicit bound":
/// the caller never waits more than `timeout`, even if the subprocess stalls.
fn run_bounded<F, T>(f: F, timeout: Duration) -> Option<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(timeout).ok()
}

// ============================================================================
// Help
// ============================================================================

fn print_help() {
    println!("skim doctor");
    println!();
    println!("  Check skim installation health and report provenance drift");
    println!();
    println!("Usage: skim doctor");
    println!();
    println!("Reports:");
    println!("  Running binary path, version, and commit");
    println!("  All skim entries on $PATH with version and commit (→ marks the winner)");
    println!("  Hook installation state for each supported agent");
    println!("      Shows: path, version, commit, pinned binary, current/stale status");
    println!("      A dev-pinned hook renders as `⚠ … dev-pinned (binary commit <sha>)`,");
    println!("      never as `✓` — `skim doctor | grep dev-pinned` is the CI guard");
    println!("  Guidance files that hold a skim block (global, project and guidance-only agents)");
    println!("      Shows: current, stale, changed or broken, and the command that refreshes it");
    println!("      Notes only: guidance never sets drift or the exit code");
    println!("  Wrapper directory (~/.skim/bin) status and symlink count");
    println!("  Cache directory and analytics DB paths");
    println!("  Old search git hooks and old search index data, as advisory notes (never drift)");
    println!("  Staleness vs. HEAD (run from the skim source directory for accurate results)");
    println!();
    println!("Exit codes:");
    println!("  0 = healthy (a verified copy of the running binary on PATH is advisory)");
    println!(
        "  1 = drift (an unverified winner at another path, hook drift, or ≥1 commit behind HEAD)"
    );
    println!("      A hook with a dev pin makes the behind-HEAD count advisory.");
    println!("      Its commit check is waived. Version mismatch, unpinned hooks,");
    println!("      and tampered or unreadable hooks stay drift.");
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::search::legacy_cache::{MAX_PROJECT_FOLDERS, MAX_SEARCH_ENTRIES, Skipped};

    const TEST_ANALYTICS: AnalyticsConfig = AnalyticsConfig {
        enabled: false,
        input_cost_per_mtok: None,
        session_id: None,
    };

    #[test]
    fn test_doctor_help_flag() {
        let result = run(&["--help".to_string()], &TEST_ANALYTICS);
        assert!(result.is_ok());
    }

    #[test]
    fn test_parse_version_from_version_output_standard() {
        assert_eq!(
            parse_version_from_version_output("skim 2.11.0 (abc1234)\n"),
            Some("2.11.0".to_string())
        );
    }

    #[test]
    fn test_parse_version_from_version_output_no_commit() {
        assert_eq!(
            parse_version_from_version_output("skim 2.11.0\n"),
            Some("2.11.0".to_string())
        );
    }

    #[test]
    fn test_parse_version_from_version_output_wrong_prefix() {
        // Not a skim binary — no "skim " prefix.
        assert_eq!(parse_version_from_version_output("other 1.0\n"), None);
    }

    #[test]
    fn test_parse_version_from_version_output_empty() {
        assert_eq!(parse_version_from_version_output(""), None);
    }

    #[test]
    fn test_run_bounded_returns_value() {
        let result = run_bounded(|| 42u32, Duration::from_secs(2));
        assert_eq!(result, Some(42));
    }

    #[test]
    fn test_run_bounded_timeout_returns_none() {
        // 60-second sleep, 50ms timeout → must return None without blocking.
        let result = run_bounded(
            || {
                std::thread::sleep(Duration::from_secs(60));
                42u32
            },
            Duration::from_millis(50),
        );
        assert_eq!(result, None);
    }

    #[test]
    fn test_print_path_section_empty_no_drift() {
        let drift = print_path_section(&[], "2.11.0", "abc1234");
        assert!(!drift, "empty PATH scan must not report drift");
    }

    #[test]
    fn test_print_path_section_running_wins_no_drift() {
        let entries = [PathEntry {
            path: PathBuf::from("/usr/local/bin/skim"),
            version: Some("2.11.0".to_string()),
            commit: Some("abc1234".to_string()),
            is_running: true,
            wins: true,
            matches_running_bytes: false,
            starts_running: false,
        }];
        let drift = print_path_section(&entries, "2.11.0", "abc1234");
        assert!(!drift, "running binary winning must not report drift");
    }

    #[test]
    fn test_print_path_section_copy_requires_byte_proof_and_known_exact_provenance() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().canonicalize().unwrap();
        for (name, contents) in [
            ("running", "binary"),
            ("copy", "binary"),
            ("longer", "binaries"),
            ("different", "differ"),
        ] {
            std::fs::write(dir.join(name), contents).unwrap();
        }
        let running = dir.join("running");
        let known_running = Some(running.as_path());
        for (case, name, running_path, expected_drift) in [
            ("same bytes", "copy", known_running, false),
            ("unknown path", "copy", None, true),
            ("size mismatch", "longer", known_running, true),
            (
                "same size, different bytes",
                "different",
                known_running,
                true,
            ),
            ("cannot read", "missing", known_running, true),
        ] {
            let path = dir.join(name);
            let entry = PathEntry {
                matches_running_bytes: path_matches_running_bytes(&path, running_path),
                path,
                version: Some("2.11.0".to_string()),
                commit: Some("abc1234".to_string()),
                is_running: false,
                wins: true,
                starts_running: false,
            };
            assert_eq!(
                print_path_section(&[entry], "2.11.0", "abc1234"),
                expected_drift,
                "{case}"
            );
        }
    }

    #[test]
    fn test_print_path_section_copy_needs_known_exact_provenance() {
        let version = Some("2.11.0");
        let commit = Some("abc1234");
        for (case, version, commit, compiled_commit) in [
            (
                "unknown compiled commit",
                version,
                Some("unknown"),
                "unknown",
            ),
            ("missing version", None, commit, "abc1234"),
            ("missing commit", version, None, "abc1234"),
            ("different version", Some("2.11.1"), commit, "abc1234"),
            ("commit prefix", version, Some("abc123"), "abc1234"),
        ] {
            let entry = PathEntry {
                path: PathBuf::from("/other/bin/skim"),
                version: version.map(str::to_owned),
                commit: commit.map(str::to_owned),
                is_running: false,
                wins: true,
                matches_running_bytes: true,
                starts_running: false,
            };
            assert!(
                print_path_section(&[entry], "2.11.0", compiled_commit),
                "{case}"
            );
        }
    }

    #[test]
    fn test_print_path_section_npm_script_needs_exact_version_and_commit() {
        for (case, version, commit, compiled_commit, expected_drift) in [
            ("same build", "2.11.0", Some("abc1234"), "abc1234", false),
            ("build with no commit", "2.11.0", None, "unknown", false),
            (
                "another version",
                "2.11.1",
                Some("abc1234"),
                "abc1234",
                true,
            ),
            ("another commit", "2.11.0", Some("def5678"), "abc1234", true),
            ("missing commit", "2.11.0", None, "abc1234", true),
        ] {
            let entry = PathEntry {
                path: PathBuf::from("/npm/lib/node_modules/rskim/bin/skim"),
                version: Some(version.to_owned()),
                commit: commit.map(str::to_owned),
                is_running: false,
                wins: true,
                matches_running_bytes: false,
                starts_running: true,
            };
            assert_eq!(
                print_path_section(&[entry], "2.11.0", compiled_commit),
                expected_drift,
                "{case}"
            );
        }
    }

    // ---- parse_commit_from_version_output ----

    #[test]
    fn test_parse_commit_from_version_output_standard() {
        // Happy path: "skim X.Y.Z (sha)" emits both version and commit.
        assert_eq!(
            parse_commit_from_version_output("skim 2.11.0 (d5695c1)\n"),
            Some("d5695c1".to_string())
        );
    }

    #[test]
    fn test_parse_commit_from_version_output_no_parenthetical() {
        // Tarball/crates.io build: no parenthetical → commit is legitimately unknown.
        assert_eq!(parse_commit_from_version_output("skim 2.11.0\n"), None);
    }

    #[test]
    fn test_parse_commit_from_version_output_wrong_prefix() {
        // Non-skim binary output must not panic and must return None.
        assert_eq!(
            parse_commit_from_version_output("other 1.0.0 (abc)\n"),
            None
        );
    }

    #[test]
    fn test_parse_commit_from_version_output_empty() {
        assert_eq!(parse_commit_from_version_output(""), None);
    }

    #[test]
    fn test_parse_commit_from_version_output_empty_parens() {
        // Malformed: empty parens must not produce an empty string commit.
        assert_eq!(parse_commit_from_version_output("skim 2.11.0 ()\n"), None);
    }

    // ---- hook_status_line: all four ScriptIntegrity states ----

    fn make_installed_facts(
        integrity: crate::cmd::integrity::ScriptIntegrity,
    ) -> crate::cmd::init::HookFacts {
        crate::cmd::init::HookFacts {
            hook_installed: true,
            hook_version: Some("2.11.0".to_string()),
            hook_commit: Some("abc1234".to_string()),
            hook_binary_pin: Some("/usr/local/bin/skim".to_string()),
            hook_uses_pinned_binary: true,
            hook_mode: crate::cmd::hooks::HookMode::Strict,
            hook_is_current: true,
            pin_is_current: true,
            hook_script_path: std::path::PathBuf::from("/some/path/skim-rewrite.sh"),
            script_integrity: integrity,
            missing_hook_events: Vec::new(),
            foreign_post_hooks: Default::default(),
        }
    }

    #[test]
    fn test_hook_status_line_tampered_is_drift_and_actionable() {
        let facts = make_installed_facts(crate::cmd::integrity::ScriptIntegrity::Tampered);
        let (drift, line) = hook_status_line(&facts, "claude-code", "2.11.0", "abc1234");

        assert!(drift, "Tampered must report drift");
        assert!(
            line.contains("tampered"),
            "message must name the tamper: {line}"
        );
        // The suppression coupling must be named.
        assert!(
            line.contains("silences drift detection"),
            "message must name the drift-detection suppression coupling: {line}"
        );
        assert!(
            line.contains("skim init"),
            "message must include skim init fix command: {line}"
        );
        assert!(
            line.contains("claude-code"),
            "message must name the agent for the fix command: {line}"
        );
    }

    #[test]
    fn test_hook_status_line_unreadable_is_drift_and_actionable() {
        let facts = make_installed_facts(crate::cmd::integrity::ScriptIntegrity::Unreadable);
        let (drift, line) = hook_status_line(&facts, "claude-code", "2.11.0", "abc1234");

        assert!(drift, "Unreadable must report drift");
        assert!(
            line.contains("unreadable"),
            "message must name the unreadable state: {line}"
        );
        // Fix 4b: Unreadable does NOT silence drift detection (only Tampered does).
        // The message must NOT claim this.
        assert!(
            !line.contains("silences drift detection"),
            "Unreadable message must NOT claim drift detection is silenced (only Tampered does): {line}"
        );
        assert!(
            line.contains("skim init"),
            "message must include skim init fix command: {line}"
        );
    }

    #[test]
    fn test_hook_status_line_no_manifest_is_advisory_not_drift() {
        let facts = make_installed_facts(crate::cmd::integrity::ScriptIntegrity::NoManifest);
        let (drift, line) = hook_status_line(&facts, "claude-code", "2.11.0", "abc1234");

        assert!(
            !drift,
            "NoManifest must NOT report drift (pre-manifest install is backward-compatible): {line}"
        );
        // Should still advise the user.
        assert!(
            line.contains("skim init"),
            "advisory should mention skim init to add detection: {line}"
        );
    }

    /// The whole point of routing `NoManifest` through the pin/currency checks
    /// (rather than returning early) is that pin drift is still reported when the
    /// manifest is absent.  This pins that composition: drift must be `true`, the
    /// pin verdict must be present, and the advisory must be appended — not
    /// substituted for it.
    #[test]
    fn test_hook_status_line_no_manifest_still_reports_pin_drift() {
        let mut facts = make_installed_facts(crate::cmd::integrity::ScriptIntegrity::NoManifest);
        facts.hook_uses_pinned_binary = false;
        let (drift, line) = hook_status_line(&facts, "claude-code", "2.11.0", "abc1234");

        assert!(
            drift,
            "an unpinned hook is drift whether or not a manifest exists: {line}"
        );
        assert!(
            line.contains("unpinned"),
            "the pin verdict must survive the advisory composition: {line}"
        );
        assert!(
            line.contains("no integrity manifest"),
            "the advisory must be appended to the pin verdict: {line}"
        );
    }

    /// Same composition on the currency branch: a stale hook with no manifest
    /// must report the version/commit mismatch AND the advisory.
    #[test]
    fn test_hook_status_line_no_manifest_still_reports_currency_drift() {
        let mut facts = make_installed_facts(crate::cmd::integrity::ScriptIntegrity::NoManifest);
        facts.hook_is_current = false;
        let (drift, line) = hook_status_line(&facts, "claude-code", "2.11.0", "zzz9999");

        assert!(drift, "a stale hook is drift: {line}");
        assert!(
            line.contains("commit mismatch"),
            "the currency verdict must survive the advisory composition: {line}"
        );
        assert!(
            line.contains("no integrity manifest"),
            "the advisory must be appended to the currency verdict: {line}"
        );
    }

    #[test]
    fn test_hook_status_line_verified_current_is_healthy() {
        let facts = make_installed_facts(crate::cmd::integrity::ScriptIntegrity::Verified);
        let (drift, line) = hook_status_line(&facts, "claude-code", "2.11.0", "abc1234");

        assert!(!drift, "Verified+current must not report drift");
        assert!(
            line.contains('✓'),
            "healthy state must show checkmark: {line}"
        );
    }

    // ---- hook_status_line: dev-pinned rendering ----
    //
    // The fixtures below all use hook commit `abc1234` with running commit
    // `9f8e7d6`. That divergence with `hook_is_current: true` IS the dev
    // scenario: the waiver is what let a commit mismatch stay "current", so the
    // line must show both values rather than imply they agree.

    /// A dev install reaches the same terminal branch a healthy strict install
    /// does — the commit gate it waived is the one that would have diverted it —
    /// and must not be rendered the same way. It keeps exit 0 (no drift) but
    /// loses the `✓`: the waiver bought a green exit code, not a clean bill of
    /// health, and a dev install that looks clean is the failure this rendering
    /// exists to prevent.
    #[test]
    fn test_hook_status_line_dev_pinned_warns_and_never_checks() {
        let mut facts = make_installed_facts(crate::cmd::integrity::ScriptIntegrity::Verified);
        facts.hook_mode = crate::cmd::hooks::HookMode::Dev;
        let (drift, line) = hook_status_line(&facts, "claude-code", "2.11.0", "9f8e7d6");

        assert!(!drift, "a dev-pinned hook must not force exit 1: {line}");
        assert!(
            line.contains('⚠') && !line.contains('✓'),
            "a dev install must render as a warning, never as healthy: {line}"
        );
        assert!(
            line.contains("dev-pinned"),
            "`skim doctor | grep dev-pinned` is the CI guard; the literal must appear: {line}"
        );
    }

    /// Both SHAs on one line: the commit the install froze and the commit the
    /// running binary was built from. Their distance is how old the dev install
    /// is — the readable form of ADR-014's ruling that dev mode keeps the REAL
    /// commit instead of writing a placeholder into the field.
    #[test]
    fn test_hook_status_line_dev_pinned_prints_both_commits() {
        let mut facts = make_installed_facts(crate::cmd::integrity::ScriptIntegrity::Verified);
        facts.hook_mode = crate::cmd::hooks::HookMode::Dev;
        let (_, line) = hook_status_line(&facts, "claude-code", "2.11.0", "9f8e7d6");

        assert!(
            line.contains("commit abc1234"),
            "the installed commit must be shown: {line}"
        );
        assert!(
            line.contains("binary commit 9f8e7d6"),
            "the running binary's commit must be shown alongside it: {line}"
        );
    }

    /// A dev install in the wrong clone must still be greppable. The pin-mismatch
    /// branch returns before the terminal one, so without the note on both
    /// branches the CI guard would silently miss exactly the multi-clone case the
    /// pin exists for.
    #[test]
    fn test_hook_status_line_dev_pinned_survives_a_pin_mismatch() {
        let mut facts = make_installed_facts(crate::cmd::integrity::ScriptIntegrity::Verified);
        facts.hook_mode = crate::cmd::hooks::HookMode::Dev;
        facts.pin_is_current = false;
        let (drift, line) = hook_status_line(&facts, "claude-code", "2.11.0", "9f8e7d6");

        assert!(!drift, "pin mismatch is advisory (C-1), dev or not: {line}");
        assert!(
            line.contains("binary pin mismatch"),
            "the pin verdict must not be swallowed by the dev note: {line}"
        );
        assert!(
            line.contains("dev-pinned"),
            "the dev note must survive the pin-mismatch branch: {line}"
        );
    }

    /// documentation-13: the CI guard is `skim doctor | grep dev-pinned`, and the
    /// one verdict it used to miss is the one that also exits 1. A dev pin does
    /// NOT waive the version check (ADR-019 — commit equality and nothing else),
    /// so a dev-pinned hook at the wrong version lands on the `✗` currency branch.
    ///
    /// RED before this: that line read `✗ … [version mismatch]` with no
    /// `dev-pinned` token, so a CI job asking "is this machine on a dev pin?" got
    /// "no" at precisely the moment the build was failing because of one.
    #[test]
    fn test_hook_status_line_dev_pinned_survives_a_version_mismatch() {
        let mut facts = make_installed_facts(crate::cmd::integrity::ScriptIntegrity::Verified);
        facts.hook_mode = crate::cmd::hooks::HookMode::Dev;
        facts.hook_is_current = false;
        // Compiled version differs from the fixture's hook version.
        let (drift, line) = hook_status_line(&facts, "claude-code", "9.9.9", "9f8e7d6");

        assert!(
            drift,
            "a version mismatch is drift, dev or not — the waiver is commit-only: {line}"
        );
        assert!(
            line.contains("version mismatch"),
            "the currency verdict must not be swallowed by the dev note: {line}"
        );
        assert!(
            line.contains("dev-pinned"),
            "the CI guard must still see the dev pin on a drift verdict: {line}"
        );
    }

    /// The same hole on the pin-format branch: an unpinned script is drift
    /// regardless of mode, and a credible declaration on one must still be
    /// greppable.
    #[test]
    fn test_hook_status_line_dev_pinned_survives_an_unpinned_script() {
        let mut facts = make_installed_facts(crate::cmd::integrity::ScriptIntegrity::Verified);
        facts.hook_mode = crate::cmd::hooks::HookMode::Dev;
        facts.hook_uses_pinned_binary = false;
        let (drift, line) = hook_status_line(&facts, "claude-code", "2.11.0", "9f8e7d6");

        assert!(drift, "an unpinned hook is drift, dev or not: {line}");
        assert!(
            line.contains("unpinned"),
            "the pin-format verdict must survive the dev note: {line}"
        );
        assert!(
            line.contains("dev-pinned"),
            "the CI guard must still see the dev pin on a drift verdict: {line}"
        );
    }

    /// PF-016: the declaration is a line in the hook script, so it is only acted
    /// on when the manifest verifies. Deleting the sidecar yields `NoManifest`,
    /// which doctor deliberately does NOT treat as drift — so a "not Tampered"
    /// gate would let anyone holding a write handle to the script self-assert dev
    /// mode. This pins that the rendering refuses it.
    #[test]
    fn test_hook_status_line_dev_declaration_needs_a_verified_manifest() {
        for integrity in [
            crate::cmd::integrity::ScriptIntegrity::NoManifest,
            crate::cmd::integrity::ScriptIntegrity::Tampered,
            crate::cmd::integrity::ScriptIntegrity::Unreadable,
        ] {
            let label = format!("{integrity:?}");
            let mut facts = make_installed_facts(integrity);
            facts.hook_mode = crate::cmd::hooks::HookMode::Dev;
            let (_, line) = hook_status_line(&facts, "claude-code", "2.11.0", "9f8e7d6");
            assert!(
                !line.contains("dev-pinned"),
                "a declaration under {label} must not be honoured: {line}"
            );
        }
    }

    /// THE INVARIANT, on the doctor side: without a credible dev declaration the
    /// rendering is what it always was. Asserted as an equality against the
    /// strict column rather than by spot-checking substrings, across every
    /// integrity state — so any future edit that leaks dev-mode text, a glyph or
    /// a spacing change into the strict path fails here.
    #[test]
    fn test_hook_status_line_strict_column_is_unchanged_by_dev_mode() {
        // `ScriptIntegrity` is deliberately not `Clone`, so each side of the pair
        // gets a freshly constructed value from the same factory.
        type MakeIntegrity = fn() -> crate::cmd::integrity::ScriptIntegrity;
        let unhonoured: [(&str, MakeIntegrity); 3] = [
            ("NoManifest", || {
                crate::cmd::integrity::ScriptIntegrity::NoManifest
            }),
            ("Tampered", || {
                crate::cmd::integrity::ScriptIntegrity::Tampered
            }),
            ("Unreadable", || {
                crate::cmd::integrity::ScriptIntegrity::Unreadable
            }),
        ];

        for (label, make) in unhonoured {
            let strict = make_installed_facts(make());
            let mut dev = make_installed_facts(make());
            dev.hook_mode = crate::cmd::hooks::HookMode::Dev;

            assert_eq!(
                hook_status_line(&strict, "claude-code", "2.11.0", "9f8e7d6"),
                hook_status_line(&dev, "claude-code", "2.11.0", "9f8e7d6"),
                "an unhonoured declaration under {label} must be invisible"
            );
        }

        // Verified is the one cell where they must DIFFER — otherwise the feature
        // does nothing and the equalities above would pass vacuously.
        let strict = make_installed_facts(crate::cmd::integrity::ScriptIntegrity::Verified);
        let mut dev = make_installed_facts(crate::cmd::integrity::ScriptIntegrity::Verified);
        dev.hook_mode = crate::cmd::hooks::HookMode::Dev;
        assert_ne!(
            hook_status_line(&strict, "claude-code", "2.11.0", "9f8e7d6"),
            hook_status_line(&dev, "claude-code", "2.11.0", "9f8e7d6"),
            "a credible dev declaration must change the line"
        );
    }

    #[test]
    fn test_hook_status_line_not_installed() {
        let facts = crate::cmd::init::HookFacts {
            hook_installed: false,
            hook_version: None,
            hook_commit: None,
            hook_binary_pin: None,
            hook_uses_pinned_binary: false,
            hook_mode: crate::cmd::hooks::HookMode::Strict,
            hook_is_current: false,
            pin_is_current: false,
            hook_script_path: std::path::PathBuf::from("/some/path/skim-rewrite.sh"),
            script_integrity: crate::cmd::integrity::ScriptIntegrity::NoManifest,
            missing_hook_events: Vec::new(),
            foreign_post_hooks: Default::default(),
        };
        let (drift, line) = hook_status_line(&facts, "gemini", "2.11.0", "abc1234");

        assert!(!drift, "not-installed must not be drift");
        assert!(
            line.contains("not installed"),
            "not-installed must say so: {line}"
        );
    }

    // ---- foreign_post_hook_notes ----

    fn facts_with_foreign_post_hooks(
        found: Vec<(&str, &str)>,
        unreadable: Vec<&str>,
    ) -> crate::cmd::init::HookFacts {
        let mut facts = make_installed_facts(crate::cmd::integrity::ScriptIntegrity::Verified);
        facts.foreign_post_hooks = crate::cmd::init::ForeignPostHooks {
            found: found
                .into_iter()
                .map(|(file, command)| crate::cmd::init::ForeignPostHook {
                    file: std::path::PathBuf::from(file),
                    command: command.to_string(),
                })
                .collect(),
            unreadable: unreadable
                .into_iter()
                .map(std::path::PathBuf::from)
                .collect(),
        };
        facts
    }

    #[test]
    fn test_foreign_post_hook_notes_empty_without_foreign_hooks() {
        let facts = facts_with_foreign_post_hooks(vec![], vec![]);
        assert!(foreign_post_hook_notes(&facts).is_empty());
    }

    #[test]
    fn test_foreign_post_hook_notes_name_each_hook_with_its_file() {
        let facts = facts_with_foreign_post_hooks(
            vec![
                ("/h/.claude/settings.local.json", "/usr/bin/one"),
                ("/p/.claude/settings.json", "/usr/bin/two"),
            ],
            vec![],
        );
        let notes = foreign_post_hook_notes(&facts);
        let hook_notes: Vec<&String> = notes
            .iter()
            .filter(|n| n.contains("other PostToolUse hook can select Bash"))
            .collect();
        assert_eq!(hook_notes.len(), 2, "{notes:?}");
        assert!(hook_notes[0].contains("/usr/bin/one"));
        assert!(hook_notes[0].contains("/h/.claude/settings.local.json"));
        assert!(hook_notes[1].contains("/usr/bin/two"));
        assert!(hook_notes[1].contains("/p/.claude/settings.json"));
    }

    #[test]
    fn test_foreign_post_hook_notes_filter_control_bytes_in_the_command() {
        let facts =
            facts_with_foreign_post_hooks(vec![("/f.json", "/bin/x\u{1b}[31m\nEXTRA")], vec![]);
        let notes = foreign_post_hook_notes(&facts).join("\n");
        assert!(!notes.contains('\u{1b}'), "{notes:?}");
        assert!(!notes.lines().any(|l| l.starts_with("EXTRA")), "{notes:?}");
    }

    #[test]
    fn test_foreign_post_hook_notes_name_an_unreadable_file() {
        let facts = facts_with_foreign_post_hooks(vec![], vec!["/h/.claude/settings.local.json"]);
        let notes = foreign_post_hook_notes(&facts);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(notes[0].contains("could not read /h/.claude/settings.local.json"));
    }

    #[test]
    fn test_foreign_post_hook_notes_empty_when_skim_is_not_installed() {
        let mut facts = facts_with_foreign_post_hooks(vec![("/f.json", "/usr/bin/one")], vec![]);
        facts.hook_installed = false;
        assert!(foreign_post_hook_notes(&facts).is_empty());
    }

    // ---- old search notes ----

    fn hooks_finding(
        dir: &str,
        block_found: bool,
        unreadable: Vec<crate::cmd::search::hooks::HookFailure>,
    ) -> crate::cmd::search::hooks::HooksFinding {
        crate::cmd::search::hooks::HooksFinding {
            dir: std::path::PathBuf::from(dir),
            block_found,
            unreadable,
        }
    }

    fn unreadable_hook(path: &str) -> crate::cmd::search::hooks::HookFailure {
        crate::cmd::search::hooks::HookFailure {
            path: std::path::PathBuf::from(path),
            step: crate::cmd::search::hooks::HookStep::Read,
            kind: std::io::ErrorKind::PermissionDenied,
        }
    }

    #[test]
    fn test_old_search_hooks_notes_are_absent_without_a_finding() {
        assert!(old_search_hooks_notes(None).is_empty());
    }

    #[test]
    fn test_old_search_hooks_notes_name_the_folder_and_put_skim_init_first() {
        let finding = hooks_finding("/r/.git/hooks", true, Vec::new());

        let notes = old_search_hooks_notes(Some(&finding));

        let [note] = notes.as_slice() else {
            panic!("a block must give one line: {notes:?}");
        };
        assert!(
            note.contains("Old search git hooks: found in \"/r/.git/hooks\""),
            "{note}"
        );
        let first_init = note.find("skim init").expect("the line names skim init");
        let uninstall = note
            .find("skim init --uninstall")
            .expect("the line names the way to remove skim completely");
        assert_ne!(
            first_init, uninstall,
            "skim init must come before skim init --uninstall: {note}"
        );
        assert!(
            note.contains("To remove skim completely, run skim init --uninstall"),
            "{note}"
        );
    }

    #[test]
    fn test_old_search_hooks_notes_say_what_init_does_with_no_agent() {
        let finding = hooks_finding("/r/.git/hooks", true, Vec::new());

        let notes = old_search_hooks_notes(Some(&finding));

        assert!(
            notes[0].contains("it needs an installed agent; with none it changes nothing"),
            "{notes:?}"
        );
    }

    #[test]
    fn test_old_search_hooks_notes_quote_control_bytes_in_the_path() {
        let finding = hooks_finding("/r\u{1b}[31m\n/hooks", true, Vec::new());

        let notes = old_search_hooks_notes(Some(&finding));

        let note = notes.join("\n");
        assert!(!note.contains('\u{1b}'), "{note:?}");
        assert_eq!(note.lines().count(), 1, "{note:?}");
    }

    #[test]
    fn test_old_search_hooks_notes_report_an_unreadable_hook_as_unknown() {
        let finding = hooks_finding(
            "/r/.git/hooks",
            false,
            vec![unreadable_hook("/r/.git/hooks/post-commit")],
        );

        let notes = old_search_hooks_notes(Some(&finding));

        assert_eq!(
            notes,
            vec![
                "  ⚠  Old search git hooks: could not read hook \"/r/.git/hooks/post-commit\" \
                 (permission denied) — check the hook by hand"
                    .to_string()
            ]
        );
    }

    #[test]
    fn test_old_search_hooks_notes_keep_the_block_line_beside_an_unreadable_hook() {
        let finding = hooks_finding(
            "/r/.git/hooks",
            true,
            vec![unreadable_hook("/r/.git/hooks/post-merge")],
        );

        let notes = old_search_hooks_notes(Some(&finding));

        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes[0].contains("found in"), "{notes:?}");
        assert!(notes[1].contains("post-merge"), "{notes:?}");
    }

    #[test]
    fn test_old_search_index_note_is_absent_without_data() {
        assert_eq!(
            old_search_index_note(None, std::path::Path::new("/c/search")),
            None
        );
    }

    fn found(report: LegacyReport) -> Option<LegacyFinding> {
        Some(LegacyFinding::Found(report))
    }

    #[test]
    fn test_old_search_index_note_gives_folders_size_and_remedy() {
        let report = LegacyReport {
            folders: 3,
            bytes: 12_340_000,
            ..LegacyReport::default()
        };
        let note = old_search_index_note(found(report), std::path::Path::new("/c/search")).unwrap();
        assert_eq!(
            note,
            "  ⚠  Old search index data: 3 folders, 12.3 MB in \"/c/search\" — run skim --clear-cache"
        );
    }

    #[test]
    fn test_old_search_index_note_says_at_least_when_entries_went_uninspected() {
        let report = LegacyReport {
            folders: 3,
            bytes: 12_340_000,
            skipped: Skipped {
                folders: 7,
                listing: true,
                crowded: 2,
            },
            ..LegacyReport::default()
        };
        let note = old_search_index_note(found(report), std::path::Path::new("/c/search")).unwrap();
        assert!(
            note.contains("Old search index data: at least 3 folders, at least 12.3 MB in"),
            "{note}"
        );
        assert!(
            note.contains(&format!(
                "7 project folders past the first {MAX_PROJECT_FOLDERS} were not inspected"
            )),
            "{note}"
        );
        assert!(
            note.contains(&format!(
                "only the first {MAX_SEARCH_ENTRIES} entries of the folder were read"
            )),
            "{note}"
        );
        assert!(note.contains("2 project folders hold more than"), "{note}");
        assert!(note.ends_with("run skim --clear-cache"), "{note}");
        assert_eq!(note.lines().count(), 1, "{note:?}");
    }

    /// With no old file among the entries read, a run of `skim --clear-cache` has
    /// nothing known to remove, so the line must not offer it as the remedy.
    #[test]
    fn test_old_search_index_note_names_the_folder_instead_of_a_remedy_that_may_do_nothing() {
        let report = LegacyReport {
            skipped: Skipped {
                folders: 0,
                listing: true,
                crowded: 0,
            },
            ..LegacyReport::default()
        };
        let note = old_search_index_note(found(report), std::path::Path::new("/c/search")).unwrap();
        assert_eq!(
            note,
            format!(
                "  ⚠  Old search index data: none found in \"/c/search\" (only the first {MAX_SEARCH_ENTRIES} entries of the folder were read) — check the folder by hand"
            )
        );
        assert!(!note.contains("--clear-cache"), "{note}");
    }

    #[test]
    fn test_old_search_index_note_counts_folders_of_another_user() {
        let report = LegacyReport {
            folders: 1,
            bytes: 2_000_000,
            foreign: 4,
            ..LegacyReport::default()
        };
        let note = old_search_index_note(found(report), std::path::Path::new("/c/search")).unwrap();
        assert_eq!(
            note,
            "  ⚠  Old search index data: 1 folders, 2.0 MB in \"/c/search\" (4 folders belong to another user and were not entered) — run skim --clear-cache"
        );

        let only_foreign = LegacyReport {
            foreign: 1,
            ..LegacyReport::default()
        };
        let note =
            old_search_index_note(found(only_foreign), std::path::Path::new("/c/search")).unwrap();
        assert_eq!(
            note,
            "  ⚠  Old search index data: none found in \"/c/search\" (1 folders belong to another user and were not entered) — check the folder by hand"
        );
    }

    /// A folder that cannot be read must not look like a folder with no old data.
    #[test]
    fn test_old_search_index_note_says_when_the_folder_could_not_be_read() {
        let finding = Some(LegacyFinding::Unreadable(
            std::io::ErrorKind::PermissionDenied,
        ));
        let note = old_search_index_note(finding, std::path::Path::new("/c/search")).unwrap();
        assert_eq!(
            note,
            "  ⚠  Old search index data: could not read \"/c/search\" (permission denied) — check the folder by hand"
        );
    }

    /// Write `script` to `dir/name` as an executable stub and return its path.
    ///
    /// A `sh` child creates the file, so this test process never holds a write
    /// descriptor on it. On Linux, `execve` of a file fails with "Text file
    /// busy" (ETXTBSY) while any process holds it open for writing. A parallel
    /// test that forks while this process holds such a descriptor keeps a copy
    /// until its child calls `exec`. `query_binary_info` then reads the failed
    /// spawn as "no version", and the test fails for a reason that is not in
    /// the code under test (#635). The child's descriptor closes when it
    /// exits, and no fork of this process can inherit it.
    #[cfg(unix)]
    fn write_stub(dir: &std::path::Path, name: &str, script: &str) -> PathBuf {
        use std::io::Write;
        let path = dir.join(name);
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
            .arg(&path)
            .stdin(Stdio::piped())
            .spawn()
            .expect("spawn sh to write the stub");
        child
            .stdin
            .take()
            .expect("piped stdin")
            .write_all(script.as_bytes())
            .expect("send the stub script to sh");
        // Bounded wait: 3000 polls of 10 ms (30 s). The bound stops a hang only;
        // it is wide so that a slow runner does not fail the test.
        let status = (0..3000)
            .find_map(|_| {
                let polled = child.try_wait().expect("poll sh");
                if polled.is_none() {
                    std::thread::sleep(Duration::from_millis(10));
                }
                polled
            })
            .unwrap_or_else(|| {
                let _ = child.kill();
                panic!("sh did not write the stub within 30 s");
            });
        assert!(status.success(), "sh could not write the stub: {status}");
        path
    }

    // ---- query_binary_info acquisition-path test ----
    //
    // This is the regression test whose absence caused Defect 1.
    // It drives the acquisition path against a stub binary that:
    //   - emits  "skim 2.11.0 (d5695c1)\n"  on  --version
    //   - exits non-zero on  --commit  (simulating a pre-B4 binary)
    //
    // Before the fix, query_binary_commit called --commit, got non-zero,
    // and returned None, yielding "commit ?" in the output. The fix extracts
    // the commit from --version and never falls through to --commit.

    #[cfg(unix)]
    #[test]
    fn test_query_binary_info_commit_from_version_no_commit_flag() {
        let dir = tempfile::TempDir::new().unwrap();

        // Write a shell stub: emits version+commit on --version, fails on --commit.
        let stub = write_stub(
            dir.path(),
            "skim-stub",
            "#!/bin/sh\n\
             if [ \"$1\" = '--version' ]; then\n\
               echo 'skim 2.11.0 (d5695c1)'\n\
               exit 0\n\
             fi\n\
             # Simulate pre-B4 binary: unknown flags → non-zero exit\n\
             echo 'error: unexpected argument' >&2\n\
             exit 1\n",
        );

        let info = query_binary_info(&stub);

        assert_eq!(
            info.version.as_deref(),
            Some("2.11.0"),
            "version must be resolved from --version output"
        );
        assert_eq!(
            info.commit.as_deref(),
            Some("d5695c1"),
            "commit must be resolved from --version parenthetical even when --commit fails (pre-B4 binary)"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_query_binary_info_no_parenthetical_falls_back_to_commit_flag() {
        let dir = tempfile::TempDir::new().unwrap();

        // Stub: --version has no parenthetical; --commit returns a sha.
        let stub = write_stub(
            dir.path(),
            "skim-stub2",
            "#!/bin/sh\n\
             if [ \"$1\" = '--version' ]; then\n\
               echo 'skim 2.11.0'\n\
               exit 0\n\
             fi\n\
             if [ \"$1\" = '--commit' ]; then\n\
               echo 'abc1234'\n\
               exit 0\n\
             fi\n\
             exit 1\n",
        );

        let info = query_binary_info(&stub);

        assert_eq!(info.version.as_deref(), Some("2.11.0"));
        assert_eq!(
            info.commit.as_deref(),
            Some("abc1234"),
            "must fall back to --commit when --version has no parenthetical"
        );
    }

    #[cfg(unix)]
    #[test]
    fn test_query_binary_info_non_skim_binary_returns_none() {
        let dir = tempfile::TempDir::new().unwrap();

        // A realistic non-skim binary: --version output lacks "skim " prefix,
        // and unknown flags (like --commit) are rejected with non-zero exit.
        // Both conditions must produce None for version and commit.
        let stub = write_stub(
            dir.path(),
            "not-skim",
            "#!/bin/sh\n\
             if [ \"$1\" = '--version' ]; then\n\
               echo 'some-other-tool 1.2.3 (xyz)'\n\
               exit 0\n\
             fi\n\
             # Unknown flag → non-zero exit (realistic non-skim behavior)\n\
             exit 1\n",
        );

        let info = query_binary_info(&stub);

        assert!(
            info.version.is_none(),
            "non-skim binary must yield version: None (output doesn't start with 'skim ')"
        );
        assert!(
            info.commit.is_none(),
            "non-skim binary must yield commit: None (--version has no 'skim ' prefix, --commit rejected)"
        );
    }

    // ---- staleness_verdict ----

    /// The invariant that makes this feature invisible to everyone who has not
    /// opted in: with `dev_mode = false` every cell is what the section printed
    /// and returned before `staleness_verdict` existed — `✓`/no-drift at zero,
    /// `✗`/drift at any non-zero count.
    #[test]
    fn test_staleness_verdict_strict_is_unchanged_from_pre_dev_behaviour() {
        assert_eq!(staleness_verdict(0, false), ("✓", false));
        for behind in [1u64, 2, 7, 4096, u64::MAX] {
            assert_eq!(
                staleness_verdict(behind, false),
                ("✗", true),
                "a strict install {behind} commits behind HEAD must still be drift"
            );
        }
    }

    /// Dev mode demotes a non-zero count to an advisory: the glyph changes and
    /// the drift contribution goes away, so this section stops forcing exit 1.
    #[test]
    fn test_staleness_verdict_dev_demotes_behind_head_to_advisory() {
        for behind in [1u64, 2, 7, 4096, u64::MAX] {
            assert_eq!(
                staleness_verdict(behind, true),
                ("⚠", false),
                "a dev-pinned install {behind} commits behind HEAD must be advisory"
            );
        }
    }

    /// Dev mode demotes; it never promotes. An up-to-date binary reports exactly
    /// the same thing in both modes, so turning dev on cannot make a healthy
    /// install look worse.
    #[test]
    fn test_staleness_verdict_up_to_date_is_identical_in_both_modes() {
        assert_eq!(staleness_verdict(0, true), staleness_verdict(0, false));
        assert_eq!(staleness_verdict(0, true), ("✓", false));
    }

    /// documentation-19: the strict arm is byte-for-byte the parenthetical the
    /// section printed before the remedy became a function, so nobody who has not
    /// opted in sees a changed line.
    #[test]
    fn test_behind_head_remedy_strict_still_names_the_rebuild() {
        assert_eq!(
            behind_head_remedy(false),
            "rebuild: cargo build -p rskim --release"
        );
    }

    /// documentation-19: a dev pin must not be handed the one remedy that cannot
    /// clear its count — `staleness_verdict` demotes the glyph for exactly that
    /// reason, and a line reading `⚠ 7 commit(s) behind HEAD (rebuild: …)` would
    /// re-advertise the hatch the demotion exists because of.
    #[test]
    fn test_behind_head_remedy_dev_does_not_advertise_the_rebuild() {
        let remedy = behind_head_remedy(true);
        assert!(
            !remedy.contains("cargo build"),
            "a dev pin's remedy must not name a command that cannot clear the count: {remedy}"
        );
        assert!(
            remedy.contains("advisory"),
            "the dev arm must say what the line is instead: {remedy}"
        );
    }

    /// The two arms must stay distinguishable: collapsing them (in either
    /// direction) silently restores the mismatch between the printed remedy and
    /// what the dev path can achieve.
    #[test]
    fn test_behind_head_remedy_arms_differ() {
        assert_ne!(behind_head_remedy(true), behind_head_remedy(false));
    }

    /// Dev mode waives the exit code, never the information: the count is still
    /// reported, so `⚠` is only ever reachable alongside a printed count. This
    /// pins that no input makes the function claim "up to date" for a non-zero
    /// count in either mode.
    #[test]
    fn test_staleness_verdict_never_reports_current_when_behind() {
        for dev_mode in [false, true] {
            let (glyph, _) = staleness_verdict(1, dev_mode);
            assert_ne!(
                glyph, "✓",
                "a binary behind HEAD must never render as up to date (dev_mode: {dev_mode})"
            );
        }
    }

    /// The fallback the print path maps an unparseable `git rev-list --count`
    /// onto must land on the drift side under strict mode, preserving the
    /// `unwrap_or(true)` it replaced.
    #[test]
    fn test_unparseable_count_fallback_is_drift_under_strict_mode() {
        assert_eq!(
            staleness_verdict(UNPARSEABLE_COUNT_IS_BEHIND, false),
            ("✗", true),
            "an unreadable count must not read as up to date"
        );
    }

    // ---- C-1: binary pin mismatch is advisory, not drift (PF-015) ----
    //
    // After C-1, `pin_is_current: false` (two-clone scenario: version and commit
    // match but binary paths differ) is an advisory (⚠), not drift (✗).  These
    // tests verify that `hook_status_line` returns `is_drift == false` for all
    // pin-mismatch states and that the advisory message is correctly composed.

    /// Verified integrity + pin_is_current: false → advisory (⚠), NOT drift.
    /// The "binary pin mismatch" message must appear with both paths.
    #[test]
    fn test_hook_status_line_pin_mismatch_verified_is_advisory() {
        let mut facts = make_installed_facts(crate::cmd::integrity::ScriptIntegrity::Verified);
        facts.pin_is_current = false;
        let (drift, line) = hook_status_line(&facts, "claude-code", "2.11.0", "abc1234");

        assert!(
            !drift,
            "pin mismatch must NOT report drift (C-1 fix): {line}"
        );
        assert!(
            line.contains("binary pin mismatch"),
            "advisory must name the pin mismatch: {line}"
        );
        assert!(
            line.contains("hook: /usr/local/bin/skim"),
            "advisory must include the hook pin path: {line}"
        );
        assert!(
            line.contains("running:"),
            "advisory must include the running binary path: {line}"
        );
        // Must NOT misattribute the cause as a commit or version problem.
        assert!(
            !line.contains("commit mismatch"),
            "must not report commit mismatch when version and commit match: {line}"
        );
        assert!(
            !line.contains("version mismatch"),
            "must not report version mismatch when version and commit match: {line}"
        );
    }

    /// NoManifest integrity + pin_is_current: false → advisory (NOT drift).
    /// Both the pin-mismatch advisory and the no-manifest note must appear.
    #[test]
    fn test_hook_status_line_pin_mismatch_no_manifest_appends_advisory() {
        let mut facts = make_installed_facts(crate::cmd::integrity::ScriptIntegrity::NoManifest);
        facts.pin_is_current = false;
        let (drift, line) = hook_status_line(&facts, "claude-code", "2.11.0", "abc1234");

        assert!(
            !drift,
            "pin mismatch is advisory regardless of manifest state (C-1 fix): {line}"
        );
        assert!(
            line.contains("binary pin mismatch"),
            "pin-mismatch advisory must survive the no-manifest composition: {line}"
        );
        assert!(
            line.contains("no integrity manifest"),
            "no-manifest note must be appended to pin-mismatch advisory: {line}"
        );
    }

    /// When the compiled commit is "unknown" (tarball/non-git build),
    /// a genuine pin mismatch must be reported as "binary pin mismatch" (advisory),
    /// NOT as "commit mismatch".  Mirrors hook_is_current()'s treatment.
    #[test]
    fn test_hook_status_line_unknown_compiled_commit_reports_pin_mismatch_not_commit_mismatch() {
        let mut facts = make_installed_facts(crate::cmd::integrity::ScriptIntegrity::Verified);
        // hook_commit is a real git SHA; the running binary is a tarball build.
        // hook_is_current: true (version matches; hook_is_current() skips commit
        // check for "unknown" compiled commit).
        facts.pin_is_current = false;
        // Pass "unknown" as compiled_commit to simulate a tarball build.
        let (drift, line) = hook_status_line(&facts, "claude-code", "2.11.0", "unknown");

        assert!(
            !drift,
            "pin mismatch is advisory, not drift (C-1 fix): {line}"
        );
        assert!(
            !line.contains("commit mismatch"),
            "must NOT report commit mismatch for a tarball-build pin mismatch \
             (the compiled commit is indeterminate): {line}"
        );
        assert!(
            line.contains("binary pin mismatch"),
            "must report binary pin mismatch advisory, not commit mismatch: {line}"
        );
    }

    /// The remedy in a drift or pin line is the installed command. It names no
    /// path inside a build folder and no `--yes` flag.
    #[test]
    fn test_hook_status_line_remedies_name_skim_init_for_unpinned_stale_and_pin_mismatch() {
        let verified = crate::cmd::integrity::ScriptIntegrity::Verified;
        let mut unpinned = make_installed_facts(crate::cmd::integrity::ScriptIntegrity::Verified);
        unpinned.hook_uses_pinned_binary = false;
        let mut stale = make_installed_facts(crate::cmd::integrity::ScriptIntegrity::Verified);
        stale.hook_is_current = false;
        let mut moved = make_installed_facts(verified);
        moved.pin_is_current = false;

        for (facts, remedy) in [
            (unpinned, "run `skim init` to pin"),
            (stale, "run `skim init` to update"),
            (moved, "run `skim init` to update"),
        ] {
            let (_, line) = hook_status_line(&facts, "claude-code", "2.11.0", "abc1234");
            assert!(line.ends_with(remedy), "{line}");
            assert!(!line.contains("target/release"), "{line}");
            assert!(!line.contains("--yes"), "{line}");
        }
    }

    // ========================================================================
    // Guidance section
    // ========================================================================

    use crate::cmd::init::{FileScope, GuidanceFact, GuidanceState, Marker, NotChecked, Reader};

    fn fact(
        readers: Vec<Reader>,
        scope: FileScope,
        shown: &str,
        state: GuidanceState,
    ) -> GuidanceFact {
        GuidanceFact {
            readers,
            scope,
            shown: PathBuf::from(shown),
            state,
        }
    }

    fn claude() -> Reader {
        Reader::Agent(AgentKind::ClaudeCode)
    }

    fn stale(version: &str) -> GuidanceState {
        GuidanceState::Stale {
            marker: Marker::Semver(version.to_string()),
        }
    }

    /// The one line a single fact gives.
    fn line_of(fact: GuidanceFact) -> String {
        let mut lines = guidance_lines(&[fact], "3.0.1", true);
        assert_eq!(lines.len(), 1, "{lines:?}");
        lines.remove(0)
    }

    #[test]
    fn test_guidance_lines_say_when_no_guidance_was_found() {
        assert_eq!(
            guidance_lines(&[], "3.0.1", true),
            vec!["  –  no skim guidance found".to_string()]
        );
    }

    #[test]
    fn test_guidance_lines_show_a_current_global_file_with_a_check_mark() {
        let line = line_of(fact(
            vec![claude()],
            FileScope::Global,
            "/home/u/.claude/CLAUDE.md",
            GuidanceState::Current,
        ));

        assert_eq!(
            line,
            "  ✓ claude-code  /home/u/.claude/CLAUDE.md  current (v3.0.1)"
        );
    }

    #[test]
    fn test_guidance_lines_name_the_scope_of_the_remedy_for_a_stale_global_file() {
        let line = line_of(fact(
            vec![Reader::Agent(AgentKind::GeminiCli)],
            FileScope::Global,
            "/home/u/.gemini/GEMINI.md",
            stale("3.0.0"),
        ));

        assert_eq!(
            line,
            "  ⚠ gemini  /home/u/.gemini/GEMINI.md  stale (v3.0.0, binary v3.0.1) \
             — run `skim init --agent gemini`"
        );
    }

    #[test]
    fn test_guidance_lines_name_the_scope_and_the_first_agent_for_a_shared_project_file() {
        let line = line_of(fact(
            vec![
                Reader::Agent(AgentKind::CodexCli),
                Reader::Agent(AgentKind::Crush),
            ],
            FileScope::Project,
            "AGENTS.md",
            stale("3.0.0"),
        ));

        assert_eq!(
            line,
            "  ⚠ codex, crush  AGENTS.md  stale (v3.0.0, binary v3.0.1) \
             — run `skim init --project --agent codex` in this folder"
        );
    }

    #[test]
    fn test_guidance_lines_ask_for_a_review_when_the_text_changed() {
        let line = line_of(fact(
            vec![Reader::Agent(AgentKind::GeminiCli)],
            FileScope::Global,
            "/home/u/.gemini/GEMINI.md",
            GuidanceState::Changed,
        ));

        assert_eq!(
            line,
            "  ⚠ gemini  /home/u/.gemini/GEMINI.md  changed (v3.0.1 marker, text differs \
             from what this skim writes) — run `skim init --agent gemini` to replace it; \
             review the diff before a commit"
        );
    }

    #[test]
    fn test_guidance_lines_remove_a_project_file_where_the_agent_has_only_its_global_setup() {
        let line = line_of(fact(
            vec![claude()],
            FileScope::ProjectOfGlobalSetup,
            "CLAUDE.md",
            GuidanceState::Changed,
        ));

        assert_eq!(
            line,
            "  ⚠ claude-code  CLAUDE.md  changed (v3.0.1 marker, text differs from what this \
             skim writes) — run `skim init --project --uninstall --agent claude-code` in this \
             folder to remove it; review the diff before a commit"
        );
    }

    #[test]
    fn test_guidance_lines_tell_the_user_to_fix_a_broken_marker_by_hand_first() {
        let line = line_of(fact(
            vec![Reader::Agent(AgentKind::Cursor)],
            FileScope::Project,
            ".cursor/rules/skim.mdc",
            GuidanceState::Broken,
        ));

        assert_eq!(
            line,
            "  ⚠ cursor  .cursor/rules/skim.mdc  broken marker (skim-start without skim-end) \
             — fix the markers by hand, then run `skim init --project --agent cursor` in this folder"
        );
    }

    #[test]
    fn test_guidance_lines_give_a_target_the_plain_init_remedy() {
        let line = line_of(fact(
            vec![Reader::Target("Kiro")],
            FileScope::Global,
            "/home/u/.kiro/steering/skim.md",
            stale("3.0.0"),
        ));

        assert_eq!(
            line,
            "  ⚠ Kiro  /home/u/.kiro/steering/skim.md  stale (v3.0.0, binary v3.0.1) \
             — run `skim init`"
        );
    }

    #[test]
    fn test_guidance_lines_give_a_file_that_was_not_checked_a_reason_and_no_remedy() {
        let line = line_of(fact(
            vec![claude()],
            FileScope::Project,
            "CLAUDE.md",
            GuidanceState::NotChecked(NotChecked::LeavesProject),
        ));

        assert_eq!(
            line,
            "  ⚠ claude-code  CLAUDE.md  not checked (it leads outside this folder)"
        );
    }

    #[test]
    fn test_guidance_lines_name_the_variable_of_a_relative_config_folder() {
        let line = line_of(fact(
            vec![claude()],
            FileScope::Global,
            "rel/CLAUDE.md",
            GuidanceState::NotChecked(NotChecked::RelativeVariable("CLAUDE_CONFIG_DIR")),
        ));

        assert!(
            line.ends_with("not checked (CLAUDE_CONFIG_DIR is not an absolute path)"),
            "{line}"
        );
    }

    #[test]
    fn test_guidance_lines_print_a_version_with_a_tag_as_it_is() {
        let line = line_of(fact(
            vec![claude()],
            FileScope::Global,
            "/h/CLAUDE.md",
            stale("3.0.0-rc.1"),
        ));

        assert!(
            line.contains("stale (v3.0.0-rc.1, binary v3.0.1)"),
            "{line}"
        );
    }

    #[test]
    fn test_guidance_lines_filter_a_marker_that_is_not_a_version() {
        let marker = Marker::Unrecognized("v1.x\u{1b}[2J\u{7}\u{202e}é".to_string());
        let line = line_of(fact(
            vec![claude()],
            FileScope::Global,
            "/h/CLAUDE.md",
            GuidanceState::Stale { marker },
        ));

        assert!(
            line.contains(
                "unrecognized marker \"v1.x?[2J???\" — run `skim init --agent claude-code`"
            ),
            "{line}"
        );
        assert!(!line.contains("stale ("), "{line}");
        assert!(!line.chars().any(char::is_control), "{line:?}");
    }

    #[test]
    fn test_guidance_lines_cut_a_long_marker_to_64_characters() {
        let marker = Marker::Unrecognized("m".repeat(200));
        let line = line_of(fact(
            vec![claude()],
            FileScope::Global,
            "/h/CLAUDE.md",
            GuidanceState::Stale { marker },
        ));

        assert!(
            line.contains(&format!("unrecognized marker \"{}\"", "m".repeat(64))),
            "{line}"
        );
    }

    #[test]
    fn test_guidance_lines_filter_control_bytes_in_a_path() {
        let line = line_of(fact(
            vec![claude()],
            FileScope::Project,
            "AGENTS\u{1b}[31m.md",
            GuidanceState::Current,
        ));

        assert!(line.contains("AGENTS?[31m.md"), "{line}");
        assert!(!line.chars().any(char::is_control), "{line:?}");
    }

    #[test]
    fn test_guidance_lines_keep_the_file_name_of_a_long_path() {
        let long = format!("/{}.claude/CLAUDE.md", "folder/".repeat(20));
        let line = line_of(fact(
            vec![claude()],
            FileScope::Global,
            &long,
            GuidanceState::Current,
        ));

        assert!(line.contains(&long), "{line}");
    }

    #[test]
    fn test_guidance_lines_say_when_the_project_files_were_not_checked() {
        let lines = guidance_lines(&[], "3.0.1", false);

        assert_eq!(
            lines,
            vec!["  ⚠  project files  not checked (could not read the current folder)".to_string()]
        );
    }
}
