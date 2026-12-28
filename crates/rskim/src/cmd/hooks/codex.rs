//! Codex CLI hook protocol implementation (awareness-only).
//!
//! Codex CLI gets no reply from the hook.

use super::{HookProtocol, HookSupport};

/// Codex CLI awareness-only hook (no PreToolUse equivalent).
pub(crate) struct CodexCliHook;

impl HookProtocol for CodexCliHook {
    fn hook_support(&self) -> HookSupport {
        HookSupport::AwarenessOnly
    }

    fn registers_hook(&self) -> bool {
        false
    }

    fn parse_input(&self, _json: &serde_json::Value) -> Option<super::HookInput> {
        None
    }
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn hook() -> CodexCliHook {
        CodexCliHook
    }

    #[test]
    fn test_codex_hook_support_is_awareness() {
        assert_eq!(hook().hook_support(), HookSupport::AwarenessOnly);
    }

    #[test]
    fn test_codex_parse_input_returns_none() {
        let json = serde_json::json!({
            "tool_input": {
                "command": "cargo test"
            }
        });
        assert!(hook().parse_input(&json).is_none());
    }
}
