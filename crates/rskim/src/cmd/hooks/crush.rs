//! Crush hook protocol implementation.
//!
//! Crush requires a command on the entry itself. Skim writes no hook.

use super::{HookInput, HookProtocol, HookSupport};

/// Reads calls from old scripts and names the file for cleanup.
pub(crate) struct CrushHook;

impl HookProtocol for CrushHook {
    fn hook_support(&self) -> HookSupport {
        HookSupport::RealHook
    }

    fn parse_input(&self, json: &serde_json::Value) -> Option<HookInput> {
        super::parse_tool_input_command(json)
    }

    fn registers_hook(&self) -> bool {
        false
    }

    // -------------------------------------------------------------------------
    // Config lifecycle overrides — Crush uses crush.json, not settings.json
    // -------------------------------------------------------------------------

    /// Crush stores hook config in `crush.json` (not `settings.json`).
    fn config_filename(&self) -> &'static str {
        "crush.json"
    }
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn hook() -> CrushHook {
        CrushHook
    }

    #[test]
    fn test_crush_hook_support_is_real() {
        assert_eq!(hook().hook_support(), HookSupport::RealHook);
    }

    #[test]
    fn test_crush_parse_input_valid() {
        let json = serde_json::json!({
            "tool_input": {
                "command": "cargo test --nocapture"
            }
        });
        let result = hook().parse_input(&json);
        assert!(result.is_some());
        assert_eq!(result.unwrap().command, "cargo test --nocapture");
    }

    #[test]
    fn test_crush_parse_input_missing_tool_input() {
        let json = serde_json::json!({});
        assert!(hook().parse_input(&json).is_none());
    }

    #[test]
    fn test_crush_parse_input_missing_command() {
        let json = serde_json::json!({
            "tool_input": {
                "file_path": "/tmp/test.rs"
            }
        });
        assert!(hook().parse_input(&json).is_none());
    }

    // ========================================================================
    // AD-HK-1 — session_id extraction
    // ========================================================================

    #[test]
    fn test_crush_parse_input_extracts_session_id() {
        let json = serde_json::json!({
            "session_id": "crush-session-abc",
            "tool_input": {
                "command": "cargo build"
            }
        });
        let result = hook().parse_input(&json).unwrap();
        assert_eq!(result.command, "cargo build");
        assert_eq!(result.session_id, Some("crush-session-abc".to_string()));
    }

    #[test]
    fn test_crush_parse_input_no_session_id() {
        let json = serde_json::json!({
            "tool_input": {
                "command": "cargo test"
            }
        });
        let result = hook().parse_input(&json).unwrap();
        assert!(result.session_id.is_none());
    }

    #[test]
    fn test_crush_parse_input_empty_session_id_is_none() {
        let json = serde_json::json!({
            "session_id": "",
            "tool_input": {
                "command": "cargo build"
            }
        });
        let result = hook().parse_input(&json).unwrap();
        assert!(
            result.session_id.is_none(),
            "empty session_id should yield None at parse boundary"
        );
    }

    // ========================================================================
    // Phase 4: Config lifecycle override tests
    // ========================================================================

    #[test]
    fn test_crush_config_filename_is_crush_json() {
        assert_eq!(hook().config_filename(), "crush.json");
    }
}
