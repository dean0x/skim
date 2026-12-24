//! Copilot CLI hook protocol implementation.
//!

use std::path::{Path, PathBuf};

use super::{HookInput, HookProtocol, HookSupport};
use crate::cmd::session::AgentKind;

/// Filename of the skim-owned hook registration for Copilot CLI.
/// Skim uses this name to find its entries.
pub(crate) const SKIM_JSON_NAME: &str = "skim.json";

/// Copilot CLI hook input.
pub(crate) struct CopilotCliHook;

impl HookProtocol for CopilotCliHook {
    fn agent_kind(&self) -> AgentKind {
        AgentKind::CopilotCli
    }

    fn hook_support(&self) -> HookSupport {
        HookSupport::RealHook
    }

    fn registers_hook(&self) -> bool {
        false
    }

    fn parse_input(&self, json: &serde_json::Value) -> Option<HookInput> {
        super::parse_tool_input_command(json)
    }

    fn generate_script(&self, version: &str, binary_path: &str) -> String {
        super::generate_hook_script(version, "copilot", binary_path, super::HookMode::Strict)
    }

    // -------------------------------------------------------------------------
    // Hook artifact location seam overrides
    //
    // Copilot CLI hook artifacts live under ~/.copilot/ (not ~/.github/),
    // and registration uses hooks/skim.json (not a settings.json entry).
    // -------------------------------------------------------------------------

    /// Hook artifacts live under `~/.copilot/` (or `$COPILOT_CONFIG_DIR` if
    /// the env override is active, or the project dir for project-scope installs).
    fn hook_config_dir(
        &self,
        resolved_config_dir: &Path,
        project_scope: bool,
        has_override: bool,
    ) -> PathBuf {
        if project_scope || has_override {
            // Project scope: keep in the project tree.
            // Env override: use the caller-supplied path verbatim (sandbox safety).
            resolved_config_dir.to_path_buf()
        } else {
            // Global default: hook artifacts go under ~/.copilot, separate from
            // the ~/.github settings/rules dir (dot_dir_name stays ".github").
            dirs::home_dir()
                .map(|h| h.join(".copilot"))
                .unwrap_or_else(|| resolved_config_dir.to_path_buf())
        }
    }

    fn hook_event_key(&self) -> &'static str {
        "preToolUse"
    }

    /// Copilot CLI matches on `bash` tool name.
    fn tool_matcher(&self) -> &'static str {
        "bash"
    }

    /// Copilot CLI config entry uses `"bash"` field (not `"command"`) and
    fn is_skim_entry(&self, entry: &serde_json::Value) -> bool {
        entry
            .get("bash")
            .and_then(|c| c.as_str())
            .is_some_and(|c| c.contains("skim-rewrite"))
    }
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cmd::hooks::{InstallOpts, UninstallOpts};

    fn hook() -> CopilotCliHook {
        CopilotCliHook
    }

    #[test]
    fn test_copilot_hook_is_real() {
        assert_eq!(hook().hook_support(), HookSupport::RealHook);
    }

    #[test]
    fn test_copilot_parse_input() {
        let json = serde_json::json!({
            "tool_input": {
                "command": "cargo test --all"
            }
        });
        let result = hook().parse_input(&json);
        assert!(result.is_some());
        assert_eq!(result.unwrap().command, "cargo test --all");
    }

    #[test]
    fn test_copilot_parse_input_missing_tool_input() {
        let json = serde_json::json!({});
        assert!(hook().parse_input(&json).is_none());
    }

    #[test]
    fn test_copilot_parse_input_missing_command() {
        let json = serde_json::json!({
            "tool_input": {
                "file_path": "/tmp/test.rs"
            }
        });
        assert!(hook().parse_input(&json).is_none());
    }

    #[test]
    fn test_copilot_generate_script_pinned_binary() {
        let script = hook().generate_script("2.0.0", "/usr/local/bin/skim");
        assert!(script.contains("#!/usr/bin/env bash"));
        assert!(script.contains("# skim-hook v2.0.0"));
        assert!(script.contains("skim init --agent copilot"));
        assert!(script.contains("SKIM_HOOK_VERSION=\"2.0.0\""));
        assert!(script.contains("export SKIM_HOOK_BINARY="));
        assert!(script.contains("export SKIM_HOOK_COMMIT="));
        assert!(script.contains("exec \"$SKIM_HOOK_BINARY\" rewrite --hook --agent copilot"));
        // PATH fallback must still be present.
        assert!(script.contains("exec skim rewrite --hook --agent copilot"));
    }

    #[test]
    fn test_copilot_agent_kind() {
        assert_eq!(hook().agent_kind(), AgentKind::CopilotCli);
    }

    #[test]
    fn test_copilot_install_default() {
        let opts = InstallOpts {
            version: "1.0.0".into(),
            config_dir: "/tmp/.copilot".into(),
            project_scope: false,
            dry_run: false,
        };
        let result = hook().install(&opts).unwrap();
        assert!(result.script_path.is_none());
        assert!(!result.config_patched);
    }

    #[test]
    fn test_copilot_uninstall_default() {
        let opts = UninstallOpts {
            config_dir: "/tmp/.copilot".into(),
            force: false,
        };
        assert!(hook().uninstall(&opts).is_ok());
    }

    // ========================================================================
    // Phase 4: Config lifecycle override tests (AC-4)
    // ========================================================================

    #[test]
    fn test_copilot_config_filename() {
        assert_eq!(hook().config_filename(), "settings.json");
    }

    #[test]
    fn test_copilot_hook_event_key_is_lowercase() {
        assert_eq!(hook().hook_event_key(), "preToolUse");
    }

    #[test]
    fn test_copilot_tool_matcher() {
        assert_eq!(hook().tool_matcher(), "bash");
    }

    #[test]
    fn test_copilot_is_skim_entry_checks_bash_field() {
        // Positive: bash field contains skim-rewrite
        let skim_entry = serde_json::json!({
            "type": "command",
            "bash": "/home/user/.github/hooks/skim-rewrite.sh",
            "matcher": "bash",
            "timeoutSec": 5
        });
        assert!(hook().is_skim_entry(&skim_entry));

        // Negative: bash field points to something else
        let other_entry = serde_json::json!({
            "type": "command",
            "bash": "/home/user/hooks/other-hook.sh",
            "matcher": "bash"
        });
        assert!(!hook().is_skim_entry(&other_entry));

        // Negative: has "command" field with skim-rewrite (wrong format for Copilot)
        let wrong_format = serde_json::json!({
            "matcher": "Bash",
            "hooks": [{"type": "command", "command": "/path/skim-rewrite.sh"}]
        });
        assert!(!hook().is_skim_entry(&wrong_format));
    }
    #[test]
    fn test_copilot_detect_hook_reads_bash_field() {
        let dir = tempfile::TempDir::new().unwrap();
        let config = serde_json::json!({
            "hooks": {
                "preToolUse": [{
                    "type": "command",
                    "bash": "/home/.github/hooks/skim-rewrite.sh",
                    "matcher": "bash",
                    "timeoutSec": 5
                }]
            }
        });
        std::fs::write(
            dir.path().join("settings.json"),
            serde_json::to_string_pretty(&config).unwrap(),
        )
        .unwrap();
        assert!(hook().detect_hook(dir.path()));
    }

    // ========================================================================
    // hook_config_dir seam — global install redirects to ~/.copilot;
    // project scope and env override suppress the redirect
    // ========================================================================

    #[test]
    fn test_copilot_hook_config_dir_passthrough_when_override() {
        let dir = tempfile::TempDir::new().unwrap();
        // has_override=true → use resolved_config_dir verbatim (sandbox safety)
        let result = hook().hook_config_dir(dir.path(), false, true);
        assert_eq!(
            result,
            dir.path(),
            "override must suppress ~/.copilot redirect"
        );
    }

    #[test]
    fn test_copilot_hook_config_dir_passthrough_when_project_scope() {
        let dir = tempfile::TempDir::new().unwrap();
        // project_scope=true → keep in project tree
        let result = hook().hook_config_dir(dir.path(), true, false);
        assert_eq!(
            result,
            dir.path(),
            "project scope must suppress ~/.copilot redirect"
        );
    }

    #[test]
    fn test_copilot_hook_config_dir_redirects_globally_without_override() {
        let dir = tempfile::TempDir::new().unwrap();
        let result = hook().hook_config_dir(dir.path(), false, false);
        // Must NOT equal the passed-in dir (which represents ~/.github)
        // and must end with ".copilot".
        assert_ne!(
            result,
            dir.path(),
            "global default must redirect away from ~/.github"
        );
        assert!(result.ends_with(".copilot"));
    }

    // ========================================================================
    // Non-regression: non-Copilot agents use default hook_config_dir passthrough
    // ========================================================================

    #[test]
    fn test_non_copilot_hook_config_dir_is_passthrough() {
        use crate::cmd::hooks::claude::ClaudeCodeHook;
        let dir = tempfile::TempDir::new().unwrap();
        let result = ClaudeCodeHook.hook_config_dir(dir.path(), false, false);
        assert_eq!(
            result,
            dir.path(),
            "ClaudeCodeHook must pass through hook_config_dir unchanged"
        );
    }
}
