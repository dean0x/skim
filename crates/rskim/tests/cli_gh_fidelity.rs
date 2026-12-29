//! `gh run watch --json` must be rejected explicitly.
//!
//! `gh run watch` is a streaming command with no well-defined JSON envelope, so skim
//! refuses the flag with a message that says so.

use assert_cmd::Command;
use predicates::prelude::*;
mod common;

fn skim_cmd() -> Command {
    let mut cmd = common::skim();
    cmd.env_remove("SKIM_PASSTHROUGH");
    cmd.env_remove("SKIM_DEBUG");
    cmd
}

// ============================================================================
// architecture-14: gh run watch --json must be rejected
// ============================================================================

/// architecture-14: `skim gh run watch --json` must fail with an actionable
/// error message on stderr rather than silently returning plain streaming text.
///
/// `gh run watch` is a streaming command with no JSON output shape; honouring
/// `--json` would require inventing a JSON envelope that does not exist.  The
/// MUST "fail loud, never silently" design constraint requires an explicit
/// rejection.
#[test]
fn test_gh_run_watch_json_flag_is_rejected() {
    skim_cmd()
        .args(["gh", "run", "watch", "--json"])
        // Pipe stdin so the command does not try to read from the terminal.
        .write_stdin("")
        .assert()
        .failure()
        // The error must name the limitation.
        .stderr(predicate::str::contains("gh run watch --json"))
        .stderr(predicate::str::contains("not supported"));
}
