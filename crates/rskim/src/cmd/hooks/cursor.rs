//! Cursor hook protocol implementation.
//!
//! Cursor uses `preToolUse` hooks via `.cursor/hooks.json`.
//! ## Config format (hooks.json)
//!
//! Cursor's hooks.json wraps entries in `{ "version": 1, "hooks": { "preToolUse": [...] } }`.
//! Each entry is a flat object `{ "command": "<path>", "matcher": "Shell", "timeout": 5 }`.
//! This differs from the Claude Code format which nests a `"hooks"` array inside each entry.

use super::{HookInput, HookProtocol, HookSupport};

/// Cursor hook implementation (`preToolUse` hooks via `.cursor/hooks.json`).
pub(crate) struct CursorHook;

impl HookProtocol for CursorHook {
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

    // -------------------------------------------------------------------------
    // Config lifecycle overrides — Cursor uses hooks.json with flat entry format
    // -------------------------------------------------------------------------

    /// Cursor stores hook config in `hooks.json` (not `settings.json`).
    fn config_filename(&self) -> &'static str {
        "hooks.json"
    }
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn hook() -> CursorHook {
        CursorHook
    }

    #[test]
    fn test_cursor_hook_is_real() {
        assert_eq!(hook().hook_support(), HookSupport::RealHook);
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
    fn test_cursor_config_filename() {
        assert_eq!(hook().config_filename(), "hooks.json");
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
