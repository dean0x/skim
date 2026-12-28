//! Integration tests for `skim agents` subcommand.

use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::TempDir;
mod common;

fn skim_cmd(home: &TempDir) -> Command {
    common::skim_sandboxed(home.path())
}

#[test]
fn test_agents_help() {
    let home = TempDir::new().unwrap();
    skim_cmd(&home)
        .args(["agents", "--help"])
        .assert()
        .success()
        .stdout(predicate::str::contains("skim agents"))
        .stdout(predicate::str::contains("--json"));
}

#[test]
fn test_agents_short_help() {
    let home = TempDir::new().unwrap();
    skim_cmd(&home)
        .args(["agents", "-h"])
        .assert()
        .success()
        .stdout(predicate::str::contains("skim agents"));
}

#[test]
fn test_agents_runs_without_crash() {
    let home = TempDir::new().unwrap();
    // Should succeed even with no agents detected
    skim_cmd(&home)
        .args(["agents"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Detected agents:"));
}

#[test]
fn test_agents_json_output_valid_json() {
    let home = TempDir::new().unwrap();
    let output = skim_cmd(&home)
        .args(["agents", "--json"])
        .output()
        .expect("failed to run skim agents --json");

    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value =
        serde_json::from_str(&stdout).expect("output should be valid JSON");

    // Verify structure
    assert!(parsed.get("agents").is_some(), "missing 'agents' key");
    let agents = parsed["agents"].as_array().expect("agents should be array");
    assert!(!agents.is_empty(), "agents array should not be empty");

    // Each agent should have expected fields
    for agent in agents {
        assert!(agent.get("name").is_some(), "missing 'name' field");
        assert!(agent.get("cli_name").is_some(), "missing 'cli_name' field");
        assert!(agent.get("detected").is_some(), "missing 'detected' field");
        assert!(agent.get("hooks").is_some(), "missing 'hooks' field");
    }
}

#[test]
fn test_agents_detects_claude_code_with_fixture() {
    let home = TempDir::new().unwrap();
    let dir = TempDir::new().unwrap();
    let project_dir = dir.path().join("test-project");
    std::fs::create_dir_all(&project_dir).unwrap();
    std::fs::write(project_dir.join("session.jsonl"), "{}").unwrap();
    std::fs::write(project_dir.join("other.jsonl"), "{}").unwrap();

    skim_cmd(&home)
        .args(["agents"])
        .env("SKIM_PROJECTS_DIR", dir.path().to_str().unwrap())
        .assert()
        .success()
        .stdout(predicate::str::contains("Claude Code"))
        .stdout(predicate::str::contains("detected"))
        .stdout(predicate::str::contains("2 files"))
        .stdout(predicate::str::contains("+ Claude Code"));
}

#[test]
fn test_agents_json_detects_claude_code_with_fixture() {
    let home = TempDir::new().unwrap();
    let dir = TempDir::new().unwrap();
    let project_dir = dir.path().join("test-project");
    std::fs::create_dir_all(&project_dir).unwrap();
    std::fs::write(project_dir.join("session.jsonl"), "{}").unwrap();

    let output = skim_cmd(&home)
        .args(["agents", "--json"])
        .env("SKIM_PROJECTS_DIR", dir.path().to_str().unwrap())
        .output()
        .expect("failed to run skim agents --json");

    assert!(output.status.success());

    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");

    let agents = parsed["agents"].as_array().unwrap();
    let claude = agents
        .iter()
        .find(|a| a["cli_name"] == "claude-code")
        .expect("should have claude-code agent");

    assert_eq!(claude["detected"], true);
    assert!(claude["sessions"].is_object(), "sessions should be present");
    assert!(
        claude["sessions"]["detail"]
            .as_str()
            .unwrap()
            .contains("1 files"),
        "expected 1 file in detail"
    );
}

#[test]
fn test_agents_lists_all_supported() {
    let home = TempDir::new().unwrap();
    let output = skim_cmd(&home)
        .args(["agents", "--json"])
        .output()
        .expect("failed to run skim agents --json");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(&stdout).expect("valid JSON");
    let agents = parsed["agents"].as_array().unwrap();

    // Should include all supported agents
    let cli_names: Vec<&str> = agents
        .iter()
        .filter_map(|a| a["cli_name"].as_str())
        .collect();

    assert!(cli_names.contains(&"claude-code"), "missing claude-code");
    assert!(cli_names.contains(&"cursor"), "missing cursor");
    assert!(cli_names.contains(&"codex"), "missing codex");
    assert!(cli_names.contains(&"gemini"), "missing gemini");
    assert!(cli_names.contains(&"copilot"), "missing copilot");
    assert!(cli_names.contains(&"crush"), "missing crush");
}

#[test]
fn test_agents_text_output_shows_all_names() {
    let home = TempDir::new().unwrap();
    skim_cmd(&home)
        .args(["agents"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Claude Code"))
        .stdout(predicate::str::contains("Cursor"))
        .stdout(predicate::str::contains("Codex CLI"))
        .stdout(predicate::str::contains("Gemini CLI"))
        .stdout(predicate::str::contains("Copilot CLI"));
}

// ============================================================================
// Phase 6: Agent output accuracy and completeness
// ============================================================================

#[test]
fn test_agents_no_agents_all_not_detected() {
    let home = TempDir::new().unwrap();
    // Point all providers to nonexistent paths -- all should show "not detected"
    let dir = TempDir::new().unwrap();
    let nonexistent = dir.path().join("nonexistent");

    let output = skim_cmd(&home)
        .args(["agents", "--json"])
        .env("SKIM_PROJECTS_DIR", nonexistent.to_str().unwrap())
        .env("SKIM_CODEX_SESSIONS_DIR", nonexistent.to_str().unwrap())
        .env("SKIM_COPILOT_DIR", nonexistent.to_str().unwrap())
        .env(
            "SKIM_CURSOR_DB_PATH",
            nonexistent.join("no-cursor.vscdb").to_str().unwrap(),
        )
        .env("SKIM_GEMINI_DIR", nonexistent.to_str().unwrap())
        .env("SKIM_CRUSH_DIR", nonexistent.to_str().unwrap())
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let agents = parsed["agents"].as_array().unwrap();

    // At minimum, Claude Code and Crush use env overrides.
    // Some agents (Cursor, Copilot, Gemini) detect from filesystem paths that
    // don't have env overrides in the agents command. But with nonexistent paths
    // set for those that do have overrides, we can at least verify the structure.
    for agent in agents {
        let name = agent["name"].as_str().unwrap();
        let detected = agent["detected"].as_bool().unwrap();
        // For agents whose detection depends on env vars we've overridden,
        // they should not be detected
        if name == "Claude Code" || name == "Crush" {
            assert!(
                !detected,
                "{name} should not be detected with nonexistent path"
            );
        }
    }
}

/// All supported agents -- single source of truth for count assertions.
const EXPECTED_AGENTS: &[&str] = &[
    "claude-code",
    "cursor",
    "codex",
    "gemini",
    "copilot",
    "crush",
];

#[test]
fn test_agents_json_has_expected_count() {
    let home = TempDir::new().unwrap();
    let output = skim_cmd(&home).args(["agents", "--json"]).output().unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let agents = parsed["agents"].as_array().unwrap();
    assert_eq!(
        agents.len(),
        EXPECTED_AGENTS.len(),
        "Should have exactly {} agent entries (one per EXPECTED_AGENTS), got {}",
        EXPECTED_AGENTS.len(),
        agents.len()
    );
}

#[test]
fn test_agents_claude_detected_with_session_count() {
    let home = TempDir::new().unwrap();
    let dir = TempDir::new().unwrap();
    let project_dir = dir.path().join("test-project");
    std::fs::create_dir_all(&project_dir).unwrap();
    std::fs::write(project_dir.join("session1.jsonl"), "{}").unwrap();
    std::fs::write(project_dir.join("session2.jsonl"), "{}").unwrap();
    std::fs::write(project_dir.join("session3.jsonl"), "{}").unwrap();

    let output = skim_cmd(&home)
        .args(["agents", "--json"])
        .env("SKIM_PROJECTS_DIR", dir.path().to_str().unwrap())
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let agents = parsed["agents"].as_array().unwrap();
    let claude = agents
        .iter()
        .find(|a| a["cli_name"] == "claude-code")
        .expect("should have claude-code agent");

    assert_eq!(claude["detected"], true);
    let detail = claude["sessions"]["detail"].as_str().unwrap();
    assert!(
        detail.contains("3 files"),
        "Should report 3 files, got: {detail}"
    );
}

#[test]
fn test_agents_crush_shows_hook_status() {
    let home = TempDir::new().unwrap();
    // skim installs no hook for Crush.
    let dir = TempDir::new().unwrap();
    let nonexistent = dir.path().join("nonexistent");

    let output = skim_cmd(&home)
        .args(["agents", "--json"])
        .env("SKIM_CRUSH_DIR", nonexistent.to_str().unwrap())
        .output()
        .unwrap();

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let agents = parsed["agents"].as_array().unwrap();
    let crush = agents
        .iter()
        .find(|a| a["cli_name"] == "crush")
        .expect("should have crush agent");

    assert_eq!(crush["detected"], false);
    assert_eq!(crush["hooks"]["status"], "not_supported");
}

#[test]
fn test_agents_text_not_detected_without_fixtures() {
    let home = TempDir::new().unwrap();
    // Text mode with no agents detected should say "not detected" for each
    let dir = TempDir::new().unwrap();
    let nonexistent = dir.path().join("nonexistent");

    skim_cmd(&home)
        .args(["agents"])
        .env("SKIM_PROJECTS_DIR", nonexistent.to_str().unwrap())
        .env("SKIM_CRUSH_DIR", nonexistent.to_str().unwrap())
        .assert()
        .success()
        .stdout(predicate::str::contains("not detected"))
        .stdout(predicate::str::contains("- "));
}

#[test]
fn agent_list_uses_the_same_folders_as_setup() {
    let home = TempDir::new().unwrap();
    let codex = home.path().join("custom-codex");
    let copilot = home.path().join("custom-copilot");
    let gemini = home.path().join("custom-gemini");
    for folder in [
        &codex,
        &copilot,
        &gemini.join(".gemini"),
        &home.path().join(".local/share/crush"),
        &home.path().join(".local/share/cursor-agent"),
    ] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let output = common::skim_sandboxed(home.path())
        .env("CODEX_HOME", &codex)
        .env("COPILOT_HOME", &copilot)
        .env("GEMINI_CLI_HOME", &gemini)
        .args(["agents", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let list: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let agents = list["agents"].as_array().unwrap();
    for name in ["codex", "copilot", "gemini", "crush", "cursor"] {
        let agent = agents
            .iter()
            .find(|agent| agent["cli_name"] == name)
            .unwrap();
        assert_eq!(agent["detected"], true, "{name}");
    }
}
