//! Copilot CLI hook protocol implementation.
//!

use std::path::{Path, PathBuf};

use super::{HookInput, HookProtocol, HookSupport};

/// Skim removes its old entries from this file, which can also hold user hooks.
pub(crate) const SKIM_JSON_NAME: &str = "skim.json";

/// Copilot CLI hook input.
pub(crate) struct CopilotCliHook;

impl HookProtocol for CopilotCliHook {
    fn hook_support(&self) -> HookSupport {
        HookSupport::RealHook
    }

    fn registers_hook(&self) -> bool {
        false
    }

    fn parse_input(&self, json: &serde_json::Value) -> Option<HookInput> {
        super::parse_tool_input_command(json)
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
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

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
    fn test_copilot_config_filename() {
        assert_eq!(hook().config_filename(), "settings.json");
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
