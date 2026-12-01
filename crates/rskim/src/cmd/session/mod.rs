//! Multi-agent session infrastructure (#61)
//!
//! Provides agent-agnostic types and the `SessionProvider` trait for scanning
//! AI agent session files. Six providers ship today (Claude Code, Codex CLI,
//! Copilot CLI, Cursor, Gemini CLI, Crush); new agents are added by
//! implementing the trait -- no conditionals in business logic.

pub(in crate::cmd) mod civil;
mod claude;
mod codex;
mod copilot;
mod crush;
mod cursor;
mod gemini;
pub(in crate::cmd) mod scan;
pub(crate) mod types;

#[allow(unused_imports)] // consumed in phase 5
pub(in crate::cmd) use claude::ScanFamily;
#[allow(unused_imports)] // consumed in phase 6
pub(in crate::cmd) use claude::{
    ScanCaps, ScanCounts, ScanInput, ScanPair, ScanResult, scan_claude_session, scan_hash,
};

#[allow(unused_imports)] // ToolResult used by learn.rs tests
pub(crate) use types::{
    AgentKind, InstructionEnv, RelativeOverride, SessionFile, TimeFilter, ToolInput,
    ToolInvocation, ToolResult, config_override, parse_duration_ago, require_absolute_override,
};

// ============================================================================
// SessionProvider trait
// ============================================================================

/// Trait implemented by each agent's session file parser.
///
/// Each agent stores session data differently. Providers normalize
/// tool invocations into agent-agnostic `ToolInvocation` structs.
#[allow(dead_code)] // agent_kind used in tests only; detect_single routes by AgentKind directly
pub(crate) trait SessionProvider {
    fn agent_kind(&self) -> AgentKind;
    fn find_sessions(&self, filter: &TimeFilter) -> anyhow::Result<Vec<SessionFile>>;
    fn parse_session(&self, file: &SessionFile) -> anyhow::Result<Vec<ToolInvocation>>;
}

// ============================================================================
// Auto-detection
// ============================================================================

/// Auto-detect available agents by checking known session paths.
///
/// Individual providers accept `SKIM_*` env-var overrides (e.g.
/// `SKIM_PROJECTS_DIR`, `SKIM_CURSOR_DB_PATH`) so integration tests
/// can redirect detection to fixture directories.
pub(crate) fn detect_agents() -> Vec<Box<dyn SessionProvider>> {
    let mut providers: Vec<Box<dyn SessionProvider>> = Vec::new();
    if let Some(p) = claude::ClaudeCodeProvider::detect() {
        providers.push(Box::new(p));
    }
    if let Some(p) = codex::CodexCliProvider::detect() {
        providers.push(Box::new(p));
    }
    if let Some(p) = copilot::CopilotCliProvider::detect() {
        providers.push(Box::new(p));
    }
    if let Some(p) = cursor::CursorProvider::detect() {
        providers.push(Box::new(p));
    }
    if let Some(p) = gemini::GeminiCliProvider::detect() {
        providers.push(Box::new(p));
    }
    if let Some(p) = crush::CrushProvider::detect() {
        providers.push(Box::new(p));
    }
    providers
}

/// Detect the single provider for a specific agent kind.
///
/// Short-circuits to only probe the requested agent's session path instead of
/// detecting all providers and filtering.
fn detect_single(kind: AgentKind) -> Vec<Box<dyn SessionProvider>> {
    let opt: Option<Box<dyn SessionProvider>> = match kind {
        AgentKind::ClaudeCode => claude::ClaudeCodeProvider::detect().map(|p| Box::new(p) as _),
        AgentKind::CodexCli => codex::CodexCliProvider::detect().map(|p| Box::new(p) as _),
        AgentKind::CopilotCli => copilot::CopilotCliProvider::detect().map(|p| Box::new(p) as _),
        AgentKind::Cursor => cursor::CursorProvider::detect().map(|p| Box::new(p) as _),
        AgentKind::GeminiCli => gemini::GeminiCliProvider::detect().map(|p| Box::new(p) as _),
        AgentKind::Crush => crush::CrushProvider::detect().map(|p| Box::new(p) as _),
    };
    opt.into_iter().collect()
}

/// Get providers filtered by agent kind, or all detected agents.
pub(crate) fn get_providers(agent_filter: Option<AgentKind>) -> Vec<Box<dyn SessionProvider>> {
    match agent_filter {
        Some(kind) => detect_single(kind),
        None => detect_agents(),
    }
}

/// Detect sources without opening session files.
/// Read text sources through the bounded reader, not through `SessionProvider`.
#[must_use]
#[allow(dead_code)] // consumed in phase 6
pub(crate) fn discover_sources(agent_filter: Option<AgentKind>) -> Vec<scan::SessionSource> {
    let kinds = match &agent_filter {
        Some(kind) => std::slice::from_ref(kind),
        None => AgentKind::all_supported(),
    };
    kinds
        .iter()
        .filter_map(|kind| match kind {
            AgentKind::ClaudeCode => claude::ClaudeCodeProvider::detect().map(|p| p.source()),
            AgentKind::CodexCli => codex::CodexCliProvider::detect().map(|p| p.source()),
            AgentKind::CopilotCli => copilot::CopilotCliProvider::detect().map(|p| p.source()),
            AgentKind::Cursor => cursor::CursorProvider::detect().map(|p| p.source()),
            AgentKind::GeminiCli => gemini::GeminiCliProvider::detect().map(|p| p.source()),
            AgentKind::Crush => crush::CrushProvider::detect().map(|p| p.source()),
        })
        .collect()
}

/// Collect all tool invocations from the given providers within a time filter.
///
/// Deduplicates invocations across agents using (input_key, timestamp) pairs.
/// This prevents double-counting when multiple agents observe the same command.
pub(crate) fn collect_invocations(
    providers: &[Box<dyn SessionProvider>],
    filter: &TimeFilter,
) -> anyhow::Result<Vec<ToolInvocation>> {
    let mut all_invocations: Vec<ToolInvocation> = Vec::new();
    for provider in providers {
        let sessions = provider.find_sessions(filter)?;
        for session_file in &sessions {
            match provider.parse_session(session_file) {
                Ok(invocations) => all_invocations.extend(invocations),
                Err(e) => {
                    eprintln!(
                        "warning: failed to parse {}: {}",
                        session_file.path.display(),
                        e
                    );
                }
            }
        }
    }

    // Skip dedup when a single provider is active -- cross-agent overlap
    // is impossible and we avoid allocating a HashSet key per invocation.
    if providers.len() > 1 {
        dedup_invocations(&mut all_invocations);
    }
    Ok(all_invocations)
}

/// Deduplicate invocations by (input_key, timestamp).
///
/// When multiple agents observe the same command at the same time,
/// only the first occurrence is retained. Order is preserved.
fn dedup_invocations(invocations: &mut Vec<ToolInvocation>) {
    let mut seen = std::collections::HashSet::new();
    invocations.retain(|inv| {
        let key = (tool_input_key(&inv.input), inv.timestamp.clone());
        seen.insert(key)
    });
}

/// Extract a string key from a ToolInput for deduplication.
fn tool_input_key(input: &ToolInput) -> String {
    match input {
        ToolInput::Read { file_path } => format!("read:{file_path}"),
        ToolInput::Bash { command } => format!("bash:{command}"),
        ToolInput::Write { file_path } => format!("write:{file_path}"),
        ToolInput::Glob { pattern } => format!("glob:{pattern}"),
        ToolInput::Grep { pattern } => format!("grep:{pattern}"),
        ToolInput::Edit { file_path } => format!("edit:{file_path}"),
        ToolInput::Other { tool_name, raw } => {
            // Use serde_json::to_string for canonical JSON representation
            // rather than Display, which is equivalent today but not guaranteed.
            let raw_str = serde_json::to_string(raw).unwrap_or_default();
            format!("other:{tool_name}:{raw_str}")
        }
    }
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::scan::{SessionSource, list_files, read_session_text};
    use super::*;
    use std::fs;
    use std::path::Path;

    pub(super) fn assert_text_source(
        provider: &impl SessionProvider,
        source: SessionSource,
        root: &Path,
        name: &str,
        fixture: &str,
    ) -> Vec<ToolInvocation> {
        let path = root.join(name);
        let nested = path.with_file_name("nested");
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join(path.file_name().unwrap()), "{}").unwrap();
        fs::write(&path, fixture).unwrap();

        let filter = TimeFilter::default();
        let legacy = provider.find_sessions(&filter).unwrap();
        assert_eq!(legacy.len(), 1);
        assert_eq!(legacy[0].path, path);

        #[cfg(unix)]
        let _outside = {
            let outside = tempfile::NamedTempFile::new().unwrap();
            std::os::unix::fs::symlink(outside.path(), path.with_file_name("rollout-out.jsonl"))
                .unwrap();
            std::os::unix::fs::symlink(&path, root.join("rollout-link.jsonl")).unwrap();
            outside
        };
        let SessionSource::TextFiles {
            agent,
            layout,
            cap,
            parse,
        } = source
        else {
            panic!("expected a text file source");
        };
        let list = list_files(&layout, &filter);
        #[cfg(unix)]
        assert_eq!(list.skipped, 2);
        assert_eq!(list.nested_not_read, 0);
        assert_eq!(list.files.len(), 1);
        assert_eq!(cap, 100 * 1024 * 1024);
        assert_eq!(agent, provider.agent_kind());
        let file = &list.files[0];
        assert_eq!(file.path, legacy[0].path.canonicalize().unwrap());
        assert_eq!(
            file.session_id.as_deref(),
            Some(legacy[0].session_id.as_str())
        );
        let text =
            read_session_text(&file.path, list.canonical_root.as_deref().unwrap(), cap).unwrap();
        let calls = parse(&text, file.session_id.as_deref().unwrap()).unwrap();
        assert_eq!(calls.len(), 1);
        assert!(matches!(&calls[0].input, ToolInput::Bash { command } if command == "cargo test"));
        calls
    }

    #[test]
    fn discover_sources_follow_the_agent_filter() {
        const SANDBOX: &str = "SKIM_TEST_DISCOVER_SOURCES_ROOT";
        const CASES: [(AgentKind, &str, &str); 6] = [
            (AgentKind::ClaudeCode, "SKIM_PROJECTS_DIR", "claude"),
            (AgentKind::CodexCli, "SKIM_CODEX_SESSIONS_DIR", "codex"),
            (AgentKind::CopilotCli, "SKIM_COPILOT_DIR", "copilot"),
            (AgentKind::Cursor, "SKIM_CURSOR_DB_PATH", "cursor.db"),
            (AgentKind::GeminiCli, "SKIM_GEMINI_DIR", "gemini"),
            (AgentKind::Crush, "SKIM_CRUSH_DIR", "crush"),
        ];
        if let Some(root) = std::env::var_os(SANDBOX) {
            let root = std::path::PathBuf::from(root);
            assert_eq!(discover_sources(None).len(), CASES.len());
            for (kind, var, name) in CASES {
                let expected = root.join(name);
                assert_eq!(std::env::var_os(var).as_deref(), Some(expected.as_os_str()));
                let mut sources = discover_sources(Some(kind));
                assert_eq!(sources.len(), 1, "{kind:?}");
                let path = match sources.pop().unwrap() {
                    SessionSource::ClaudeFiles(layout) if kind == AgentKind::ClaudeCode => {
                        layout.root
                    }
                    SessionSource::CursorDb { path } if kind == AgentKind::Cursor => path,
                    SessionSource::TextFiles { agent, layout, .. }
                        if kind == agent
                            && kind != AgentKind::ClaudeCode
                            && kind != AgentKind::Cursor =>
                    {
                        layout.root
                    }
                    _ => panic!("wrong source for {kind:?}"),
                };
                assert_eq!(path, expected);
            }
            fs::remove_file(root.join("cursor.db")).unwrap();
            assert!(discover_sources(Some(AgentKind::Cursor)).is_empty());
            return;
        }

        // Change the environment only in the child test process.
        let dir = tempfile::tempdir().unwrap();
        for (kind, _, name) in CASES {
            let path = dir.path().join(name);
            if kind == AgentKind::Cursor {
                fs::write(path, "").unwrap();
            } else {
                fs::create_dir(path).unwrap();
            }
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "cmd::session::tests::discover_sources_follow_the_agent_filter",
                "--nocapture",
            ])
            .env("HOME", dir.path())
            .env(SANDBOX, dir.path())
            .envs(CASES.map(|(_, var, name)| (var, dir.path().join(name))))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
        assert!(output.stderr.is_empty());
    }

    fn make_invocation(command: &str, timestamp: &str, agent: AgentKind) -> ToolInvocation {
        ToolInvocation {
            tool_name: "Bash".to_string(),
            input: ToolInput::Bash {
                command: command.to_string(),
            },
            timestamp: timestamp.to_string(),
            session_id: "test-session".to_string(),
            agent,
            result: None,
        }
    }

    #[test]
    fn test_dedup_same_command_same_timestamp() {
        let mut invocations = vec![
            make_invocation("cargo test", "2026-01-01T00:00:00Z", AgentKind::ClaudeCode),
            make_invocation("cargo test", "2026-01-01T00:00:00Z", AgentKind::GeminiCli),
        ];
        dedup_invocations(&mut invocations);
        assert_eq!(invocations.len(), 1, "same cmd+ts should dedup to 1");
        assert_eq!(
            invocations[0].agent,
            AgentKind::ClaudeCode,
            "first occurrence should be retained"
        );
    }

    #[test]
    fn test_dedup_same_command_different_timestamp() {
        let mut invocations = vec![
            make_invocation("cargo test", "2026-01-01T00:00:00Z", AgentKind::ClaudeCode),
            make_invocation("cargo test", "2026-01-01T00:01:00Z", AgentKind::GeminiCli),
        ];
        dedup_invocations(&mut invocations);
        assert_eq!(
            invocations.len(),
            2,
            "same cmd but different ts should be preserved"
        );
    }

    #[test]
    fn test_dedup_different_commands_same_timestamp() {
        let mut invocations = vec![
            make_invocation("cargo test", "2026-01-01T00:00:00Z", AgentKind::ClaudeCode),
            make_invocation("cargo build", "2026-01-01T00:00:00Z", AgentKind::ClaudeCode),
        ];
        dedup_invocations(&mut invocations);
        assert_eq!(
            invocations.len(),
            2,
            "different commands should be preserved"
        );
    }

    #[test]
    fn test_dedup_empty_list() {
        let mut invocations: Vec<ToolInvocation> = Vec::new();
        dedup_invocations(&mut invocations);
        assert!(invocations.is_empty());
    }

    #[test]
    fn test_tool_input_key_variants() {
        assert_eq!(
            tool_input_key(&ToolInput::Bash {
                command: "cargo test".to_string()
            }),
            "bash:cargo test"
        );
        assert_eq!(
            tool_input_key(&ToolInput::Read {
                file_path: "/tmp/test.rs".to_string()
            }),
            "read:/tmp/test.rs"
        );
        assert_eq!(
            tool_input_key(&ToolInput::Write {
                file_path: "/tmp/out.rs".to_string()
            }),
            "write:/tmp/out.rs"
        );
    }
}
