//! Gemini CLI hook protocol implementation.
//!
//! Implements the `HookProtocol` trait for Gemini CLI's BeforeTool event.
//!
//! Gemini CLI's hook protocol is nearly identical to Claude Code's:
//! - Config: `.gemini/settings.json`
//! - Event: `BeforeTool`
//! - Input: `{ "tool_name": "run_shell_command", "tool_input": { "command": "cargo test" } }`
//!
use super::{HookInput, HookProtocol, HookSupport};

/// Gemini CLI hook implementation.
pub(crate) struct GeminiCliHook;

impl HookProtocol for GeminiCliHook {
    fn hook_support(&self) -> HookSupport {
        HookSupport::RealHook
    }

    fn parse_input(&self, json: &serde_json::Value) -> Option<HookInput> {
        super::parse_tool_input_command(json)
    }

    // -------------------------------------------------------------------------
    // Config lifecycle overrides — Gemini CLI uses BeforeTool event key
    // -------------------------------------------------------------------------

    /// Gemini CLI uses `BeforeTool` instead of `PreToolUse`.
    fn hook_event_key(&self) -> &'static str {
        "BeforeTool"
    }

    /// Gemini CLI matches on `run_shell_command` (not `Bash`).
    fn tool_matcher(&self) -> &'static str {
        "run_shell_command"
    }

    /// Gemini CLI uses milliseconds for timeout (60 000 ms = 60 s).
    fn hook_timeout(&self) -> u64 {
        60000
    }
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn hook() -> GeminiCliHook {
        GeminiCliHook
    }

    #[test]
    fn test_gemini_hook_is_real() {
        assert_eq!(hook().hook_support(), HookSupport::RealHook);
    }

    #[test]
    fn test_gemini_parse_input() {
        let json = serde_json::json!({
            "tool_name": "shell",
            "tool_input": {
                "command": "cargo test"
            }
        });
        let input = hook().parse_input(&json).expect("should parse input");
        assert_eq!(input.command, "cargo test");
    }

    #[test]
    fn test_gemini_parse_input_missing_command() {
        // Missing tool_input entirely
        let json = serde_json::json!({"tool_name": "shell"});
        assert!(hook().parse_input(&json).is_none());

        // tool_input present but no command
        let json = serde_json::json!({
            "tool_name": "shell",
            "tool_input": {}
        });
        assert!(hook().parse_input(&json).is_none());

        // command is not a string
        let json = serde_json::json!({
            "tool_name": "shell",
            "tool_input": {
                "command": 42
            }
        });
        assert!(hook().parse_input(&json).is_none());
    }

    // ========================================================================
    // Phase 4: Config lifecycle override tests
    // ========================================================================

    #[test]
    fn test_gemini_config_filename_is_settings_json() {
        assert_eq!(hook().config_filename(), "settings.json");
    }

    #[test]
    fn test_gemini_hook_event_key_is_before_tool() {
        assert_eq!(hook().hook_event_key(), "BeforeTool");
    }

    #[test]
    fn test_gemini_tool_matcher() {
        assert_eq!(hook().tool_matcher(), "run_shell_command");
    }

    #[test]
    fn test_gemini_hook_timeout_is_milliseconds() {
        // Gemini uses milliseconds — 60 000 ms = 60 s
        assert_eq!(hook().hook_timeout(), 60000);
    }

    #[test]
    fn test_gemini_build_config_entry_shape() {
        let entry = hook().build_config_entry("/home/user/.gemini/hooks/skim-rewrite.sh");
        // Matcher must be run_shell_command (not Bash)
        assert_eq!(entry["matcher"], "run_shell_command");
        // Timeout must be 60000 (milliseconds)
        let hooks_arr = entry["hooks"]
            .as_array()
            .expect("entry should have hooks array");
        let timeout = hooks_arr[0]["timeout"]
            .as_u64()
            .expect("timeout should be u64");
        assert_eq!(timeout, 60000, "Gemini timeout must be 60000 ms");
    }

    #[test]
    fn test_gemini_upsert_hook_uses_before_tool() {
        let mut config = serde_json::json!({});
        hook()
            .upsert_hook(&mut config, "/path/skim-rewrite.sh")
            .unwrap();

        // Should be under BeforeTool, not PreToolUse
        assert!(
            config["hooks"]["BeforeTool"].is_array(),
            "should use BeforeTool event key"
        );
        assert!(
            config["hooks"].get("PreToolUse").is_none(),
            "should NOT use PreToolUse"
        );
    }
}
