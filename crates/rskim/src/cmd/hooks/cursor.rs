//! Cursor hook protocol implementation.
//!
//! Cursor uses `preToolUse` hooks via `.cursor/hooks.json`.
//! ## Config format (hooks.json)
//!
//! Cursor's hooks.json wraps entries in `{ "version": 1, "hooks": { "preToolUse": [...] } }`.
//! Each entry is a flat object `{ "command": "<path>", "matcher": "Shell", "timeout": 5 }`.
//! This differs from the Claude Code format which nests a `"hooks"` array inside each entry.

use super::{HookInput, HookProtocol, HookSupport};
use crate::cmd::session::AgentKind;

/// Cursor hook implementation (`preToolUse` hooks via `.cursor/hooks.json`).
pub(crate) struct CursorHook;

impl HookProtocol for CursorHook {
    fn agent_kind(&self) -> AgentKind {
        AgentKind::Cursor
    }

    fn hook_support(&self) -> HookSupport {
        HookSupport::RealHook
    }

    fn registers_hook(&self) -> bool {
        false
    }

    fn parse_input(&self, json: &serde_json::Value) -> Option<HookInput> {
        // Cursor puts command at top level, not nested under tool_input
        let command = json.get("command").and_then(|c| c.as_str())?.to_string();
        // AD-HK-1: Extract session_id from top-level JSON field if present.
        // F8: Filter empty strings at the parse boundary so callers never see Some("").
        let session_id = json
            .get("session_id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        Some(HookInput {
            command,
            session_id,
        })
    }

    fn generate_script(&self, version: &str, binary_path: &str) -> String {
        super::generate_hook_script(version, "cursor", binary_path, super::HookMode::Strict)
    }

    // -------------------------------------------------------------------------
    // Config lifecycle overrides — Cursor uses hooks.json with flat entry format
    // -------------------------------------------------------------------------

    /// Cursor stores hook config in `hooks.json` (not `settings.json`).
    fn config_filename(&self) -> &'static str {
        "hooks.json"
    }

    /// Cursor uses `preToolUse` (lowercase) as the event key.
    fn hook_event_key(&self) -> &'static str {
        "preToolUse"
    }

    /// Cursor matches on `Shell` tool name.
    fn tool_matcher(&self) -> &'static str {
        "Shell"
    }

    /// Cursor entries are flat objects — skim entries have a top-level `"command"` field.
    fn is_skim_entry(&self, entry: &serde_json::Value) -> bool {
        entry
            .get("command")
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

    fn hook() -> CursorHook {
        CursorHook
    }

    #[test]
    fn test_cursor_hook_is_real() {
        assert_eq!(hook().hook_support(), HookSupport::RealHook);
    }

    #[test]
    fn test_cursor_agent_kind() {
        assert_eq!(hook().agent_kind(), AgentKind::Cursor);
    }

    #[test]
    fn test_cursor_parse_input() {
        let json = serde_json::json!({
            "command": "cargo test --nocapture"
        });
        let result = hook().parse_input(&json);
        assert!(result.is_some());
        assert_eq!(result.unwrap().command, "cargo test --nocapture");
    }

    #[test]
    fn test_cursor_parse_input_missing_command() {
        let json = serde_json::json!({});
        assert!(hook().parse_input(&json).is_none());
    }

    #[test]
    fn test_cursor_parse_input_non_string_command() {
        let json = serde_json::json!({
            "command": 42
        });
        assert!(hook().parse_input(&json).is_none());
    }

    #[test]
    fn test_cursor_generate_script_pinned_binary() {
        let script = hook().generate_script("1.2.0", "/usr/local/bin/skim");
        assert!(script.contains("#!/usr/bin/env bash"));
        assert!(script.contains("# skim-hook v1.2.0"));
        assert!(script.contains("SKIM_HOOK_VERSION=\"1.2.0\""));
        assert!(script.contains("export SKIM_HOOK_BINARY="));
        assert!(script.contains("export SKIM_HOOK_COMMIT="));
        assert!(script.contains("exec \"$SKIM_HOOK_BINARY\" rewrite --hook --agent cursor"));
        // PATH fallback must still be present.
        assert!(script.contains("exec skim rewrite --hook --agent cursor"));
    }

    #[test]
    fn test_cursor_generate_script_zero_stderr() {
        let script = hook().generate_script("1.0.0", "/usr/local/bin/skim");
        // No eprintln or echo to stderr in generated script
        assert!(!script.contains(">&2"));
        assert!(!script.contains("echo"));
        assert!(!script.contains("eprintln"));
    }

    #[test]
    fn test_cursor_generate_script_init_comment() {
        let script = hook().generate_script("1.0.0", "/usr/local/bin/skim");
        assert!(script.contains("skim init --agent cursor"));
    }

    // ========================================================================
    // Phase 4: Config lifecycle override tests (AC-2)
    // ========================================================================

    #[test]
    fn test_cursor_config_filename() {
        assert_eq!(hook().config_filename(), "hooks.json");
    }

    #[test]
    fn test_cursor_hook_event_key() {
        assert_eq!(hook().hook_event_key(), "preToolUse");
    }

    #[test]
    fn test_cursor_tool_matcher() {
        assert_eq!(hook().tool_matcher(), "Shell");
    }

    #[test]
    fn test_cursor_is_skim_entry_positive() {
        let entry = serde_json::json!({
            "command": "/home/user/.cursor/hooks/skim-rewrite.sh",
            "matcher": "Shell",
            "timeout": 5
        });
        assert!(hook().is_skim_entry(&entry));
    }

    #[test]
    fn test_cursor_is_skim_entry_negative() {
        // Not a skim entry — different command
        let other = serde_json::json!({
            "command": "/home/user/.cursor/hooks/other-hook.sh",
            "matcher": "Shell",
            "timeout": 5
        });
        assert!(!hook().is_skim_entry(&other));

        // Not a skim entry — no command field
        let no_command = serde_json::json!({
            "matcher": "Shell"
        });
        assert!(!hook().is_skim_entry(&no_command));
    }

    #[test]
    fn test_cursor_install_default() {
        let opts = InstallOpts {
            version: "1.0.0".into(),
            config_dir: "/tmp/.cursor".into(),
            project_scope: false,
            dry_run: false,
        };
        let result = hook().install(&opts).unwrap();
        assert!(result.script_path.is_none());
        assert!(!result.config_patched);
    }

    #[test]
    fn test_cursor_uninstall_default() {
        let opts = UninstallOpts {
            config_dir: "/tmp/.cursor".into(),
            force: false,
        };
        assert!(hook().uninstall(&opts).is_ok());
    }

    // ========================================================================
    // B8: AD-HK-1 — Cursor session_id extraction
    // ========================================================================

    /// AD-HK-1: Cursor parse_input extracts session_id from top-level JSON.
    #[test]
    fn test_cursor_parse_input_extracts_session_id() {
        let json = serde_json::json!({
            "session_id": "cursor-session-xyz",
            "command": "cargo test"
        });
        let result = hook().parse_input(&json).unwrap();
        assert_eq!(result.command, "cargo test");
        assert_eq!(result.session_id, Some("cursor-session-xyz".to_string()));
    }

    /// F8: empty session_id is treated as None at the parse boundary.
    #[test]
    fn test_cursor_parse_input_empty_session_id_is_none() {
        let json = serde_json::json!({
            "session_id": "",
            "command": "cargo test"
        });
        let result = hook().parse_input(&json).unwrap();
        assert_eq!(result.command, "cargo test");
        assert!(
            result.session_id.is_none(),
            "empty session_id should yield None at parse boundary"
        );
    }

    /// AD-HK-1: session_id is None when absent from Cursor hook JSON.
    #[test]
    fn test_cursor_parse_input_no_session_id() {
        let json = serde_json::json!({
            "command": "cargo build --release"
        });
        let result = hook().parse_input(&json).unwrap();
        assert_eq!(result.command, "cargo build --release");
        assert!(
            result.session_id.is_none(),
            "session_id should be None when absent"
        );
    }
}
