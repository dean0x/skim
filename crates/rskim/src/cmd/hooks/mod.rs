//! Hook protocol abstraction for multi-agent hook integration.
//!
//! Each agent that supports tool interception hooks implements `HookProtocol`.
//! Agents without hook support use awareness-only installation.
//!
//! ## Config lifecycle methods
//!
//! The trait includes config-lifecycle methods with sane defaults covering the
//! Claude Code `settings.json` / `hooks.<event>` format. Agents that use a
//! different on-disk format override the relevant methods:
//!
//! | Agent       | Config file          | Event keys               | Matcher           | Hook artifacts dir |
//! |-------------|----------------------|--------------------------|-------------------|--------------------|
//! | Claude Code | settings.json        | PreToolUse, PostToolUse  | Bash              | ~/.claude          |
//! | Cursor      | hooks.json           | preToolUse               | Shell             | ~/.config/Cursor   |
//! | Gemini CLI  | settings.json        | BeforeTool               | run_shell_command | ~/.gemini          |
//! | Copilot CLI | hooks/skim.json      | preToolUse               | bash (detect only)| ~/.copilot         |
//! | Crush       | none (no hook entry) | PreToolUse               | Bash              | ~/.crush           |
//! | Codex CLI   | (none)               | (none)                   | (none)            | (none)             |
//!
//! Only Claude Code registers a second event: `PostToolUse`, where the hook can
//! replace the captured output of a Bash call that already ran (see
//! `claude::format_post_response`). Every other agent has the one event key.
//!
//! **Copilot CLI** is special: hook artifacts (script, sidecar, `skim.json`) live
//! under `~/.copilot/hooks/` while the agent's settings/rules remain at `~/.github/`.
//! `dot_dir_name()` stays `".github"` for the rules-dir and project instructions;
//! only `hook_config_dir()` redirects to `~/.copilot`.
//!
//! Only Claude Code gets a changed command. For a tool whose output skim
//! must mask, the hook can pass on `ask` or `deny` from the user's own rules.

pub(crate) mod claude;
mod claude_rules;
pub(crate) mod codex;
pub(crate) mod copilot;
pub(crate) mod crush;
pub(crate) mod cursor;
pub(crate) mod gemini;
pub(crate) mod path_rules;
pub(crate) mod user_rules;

use super::session::AgentKind;
use crate::cmd::integrity::ScriptIntegrity;
use user_rules::UserRules;

/// Whether an agent supports real hooks or awareness-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HookSupport {
    /// Agent supports real tool interception hooks.
    RealHook,
    /// Agent has no hook mechanism; install awareness files only.
    AwarenessOnly,
}

/// Input extracted from agent's hook event JSON.
///
/// AD-HK-1: session_id is extracted from the hook JSON event so that every
/// skim command rewritten in hook mode is tagged with the originating agent
/// session. This enables per-session analytics grouping in the stats dashboard.
#[derive(Debug, Clone)]
pub(crate) struct HookInput {
    pub(crate) command: String,
    /// AD-HK-1: Originating agent session ID, if present in the hook JSON.
    pub(crate) session_id: Option<String>,
}

/// A permission decision that the hook passes on from the user's own rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Decision<'a> {
    /// Ask the user before the changed command runs.
    Ask { rewritten_command: &'a str },
    /// Refuse the command.
    Deny,
}

/// Result of a hook installation.
#[derive(Debug)]
#[allow(dead_code)] // Used in per-agent install() tests
pub(crate) struct InstallResult {
    pub(crate) script_path: Option<std::path::PathBuf>,
    pub(crate) config_patched: bool,
}

/// Options passed to install/uninstall.
#[derive(Debug)]
#[allow(dead_code)] // Used in per-agent install() tests
pub(crate) struct InstallOpts {
    pub(crate) version: String,
    pub(crate) config_dir: std::path::PathBuf,
    pub(crate) project_scope: bool,
    pub(crate) dry_run: bool,
}

/// Options for uninstall.
#[derive(Debug)]
#[allow(dead_code)] // Used in per-agent uninstall() tests
pub(crate) struct UninstallOpts {
    pub(crate) config_dir: std::path::PathBuf,
    pub(crate) force: bool,
}

/// Trait for agent-specific hook protocols.
///
/// Each agent's hook system is different. This trait normalizes:
/// - Hook event parsing (agent JSON -> HookInput)
/// - Response formatting (rewritten command -> agent JSON)
/// - Script generation (binary path -> shell script)
/// - Config lifecycle (config file name, event key, entry format)
/// - Installation/uninstallation
pub(crate) trait HookProtocol {
    #[allow(dead_code)] // Used in tests only
    fn agent_kind(&self) -> AgentKind;

    fn hook_support(&self) -> HookSupport;
    fn parse_input(&self, json: &serde_json::Value) -> Option<HookInput>;

    /// Check a call before the tool runs. On refusal, name the field in the log.
    /// An agent can answer only if its hook can identify the call.
    fn is_own_call(&self, _json: &serde_json::Value) -> Result<(), &'static str> {
        Err("agent")
    }

    /// Build the hook response for a rewrite to `rewritten_command`.
    ///
    /// `tool_input` is the agent's original `tool_input` value, when the hook
    /// input has one. A protocol whose host replaces the whole tool input with
    /// the response copies its other fields from it.
    fn format_response(
        &self,
        _tool_input: Option<&serde_json::Value>,
        _rewritten_command: &str,
    ) -> Option<serde_json::Value> {
        None
    }

    /// The user's own ask and deny rules for the shell tool, read from the
    /// files of this host. `cwd` is the folder of the command, `None` when it is
    /// not known.
    ///
    /// Default: no rules.
    fn user_rules(&self, _cwd: Option<&std::path::Path>) -> UserRules {
        UserRules::default()
    }

    /// Build a hook response that carries a permission decision.
    ///
    /// Only for a command whose output skim must mask: there the host sees a
    /// changed command, so the hook passes the answer of the user's rules on.
    /// Default: `None`, the host has no such answer.
    fn format_decision(
        &self,
        _tool_input: Option<&serde_json::Value>,
        _decision: Decision<'_>,
    ) -> Option<serde_json::Value> {
        None
    }

    /// Render this agent's hook script in the DEFAULT (strict) install mode.
    ///
    /// Test-only, and deliberately not parameterised by [`HookMode`]: the
    /// production writer is `init::install::create_hook_script`, which calls
    /// [`generate_hook_script`] with the mode the invocation requested. A second
    /// mode-carrying entry point would be a second place for `--dev` to be got
    /// wrong, for a method no production path reaches.
    #[allow(dead_code)] // Used in tests only
    fn generate_script(&self, version: &str, binary_path: &str) -> String;

    // -------------------------------------------------------------------------
    // Hook artifact location seam
    //
    // `hook_config_dir` is the single point of indirection that decouples where
    // hook scripts, SHA sidecars, and registration files (settings entry or
    // skim.json) live from the agent's main config directory (`config_dir`).
    // All call sites that derive hook artifact paths must route through this seam.
    // -------------------------------------------------------------------------

    /// Directory where hook artifacts (script, SHA sidecar, hook registration)
    /// live for this agent.
    ///
    /// For all agents except Copilot CLI this equals `resolved_config_dir`
    /// unchanged (passthrough default).
    ///
    /// Copilot CLI overrides to `~/.copilot` so that hook artifacts are stored
    /// separately from the `~/.github` settings/rules dir.  Two conditions force
    /// the override off so callers always stay sandboxable:
    ///
    /// - `project_scope = true` → caller requested a cwd-relative install; keep
    ///   the path within the project tree.
    /// - `has_override = true` → a `<AGENT>_CONFIG_DIR` env var is in effect;
    ///   the caller-supplied path was explicitly chosen and must be honored.
    fn hook_config_dir(
        &self,
        resolved_config_dir: &std::path::Path,
        _project_scope: bool,
        _has_override: bool,
    ) -> std::path::PathBuf {
        resolved_config_dir.to_path_buf()
    }

    /// Whether hook registration lives in a dedicated file inside the hooks
    /// directory (`hooks/skim.json`) rather than as an entry in the agent's
    /// main settings file.
    ///
    /// Default: `false` (Claude Code, Gemini CLI, Cursor, Crush — all use
    /// settings.json / hooks.json / crush.json entries).
    /// Copilot CLI override: `true` (uses `hook_config_dir/hooks/skim.json`).
    fn uses_dedicated_hook_file(&self) -> bool {
        false
    }

    /// Whether `skim init` registers a hook for this agent. When `false`, it sets
    /// up only the instructions and the PATH wrappers.
    ///
    /// Default: `true`. Crush override: `false`, because Crush stops at an entry
    /// in the form of [`upsert_hook`](Self::upsert_hook).
    fn registers_hook(&self) -> bool {
        true
    }

    /// Whether the hook changes commands in the current version of this agent. The
    /// instructions speak of a hook only then.
    ///
    /// Default: `false`. Claude Code override: `true`.
    fn changes_commands(&self) -> bool {
        false
    }

    /// Detect whether the skim hook is registered via the dedicated hook-file
    /// mechanism.
    ///
    /// Called only when `uses_dedicated_hook_file()` is `true`.
    /// Default: always `false` (settings.json agents use `detect_hook` instead).
    /// Copilot CLI override: `true` when `hooks/skim.json` contains a skim entry.
    fn detect_hook_registration(&self, _hook_config_dir: &std::path::Path) -> bool {
        false
    }

    /// Write the hook registration to its agent-specific location.
    ///
    /// For settings.json-based agents: no-op; `patch_settings` in `install.rs`
    /// handles the write (returns `Ok(false)`).
    /// Copilot CLI: writes `hooks/skim.json` with the versioned envelope and
    /// returns `Ok(true)`.
    fn install_hook_registration(
        &self,
        _hook_config_dir: &std::path::Path,
        _script_path: &str,
    ) -> anyhow::Result<bool> {
        Ok(false)
    }

    /// Remove the hook registration from its agent-specific location.
    ///
    /// For settings.json-based agents: no-op, returns `Ok(false)`.
    /// Copilot CLI: deletes `hooks/skim.json`, returns `Ok(true)` on success.
    fn remove_hook_registration(&self, _hook_config_dir: &std::path::Path) -> anyhow::Result<bool> {
        Ok(false)
    }

    /// Scan for non-skim hooks at the agent-specific hook location.
    ///
    /// Default: delegates to `scan_other_hooks(hook_config_dir)` which reads
    /// the settings.json / hooks.json / crush.json file.
    /// Copilot CLI override: enumerates `*.json` files in
    /// `hook_config_dir/hooks/`, returning command strings from any file that
    /// is not `skim.json`.
    fn scan_foreign_hooks(&self, hook_config_dir: &std::path::Path) -> Vec<String> {
        self.scan_other_hooks(hook_config_dir)
    }

    // -------------------------------------------------------------------------
    // Config lifecycle methods
    //
    // Default implementations match the Claude Code `settings.json` /
    // `hooks.<event>` format. Agents with different config formats override
    // the relevant methods.
    // -------------------------------------------------------------------------

    /// Name of the config file that contains hook configuration.
    ///
    /// Default: `"settings.json"` (Claude Code, Gemini CLI, Copilot CLI).
    /// Override: Cursor → `"hooks.json"`, Crush → `"crush.json"`.
    fn config_filename(&self) -> &'static str {
        "settings.json"
    }

    /// The primary event key under `hooks`: the one that carries the rewrite
    /// hook, and the one detection and diagnostics read.
    ///
    /// Default: `"PreToolUse"` (Claude Code, Crush).
    /// Override: Gemini CLI → `"BeforeTool"`, Cursor → `"preToolUse"`, Copilot CLI → `"preToolUse"`.
    fn hook_event_key(&self) -> &'static str {
        "PreToolUse"
    }

    /// Every event key under `hooks` that skim registers its entry in.
    ///
    /// Default: the primary key alone. Claude Code overrides it to add
    /// `"PostToolUse"`. `upsert_hook` writes one entry per key.
    fn hook_event_keys(&self) -> Vec<&'static str> {
        vec![self.hook_event_key()]
    }

    /// The tool matcher value used when inserting a hook entry.
    ///
    /// Default: `"Bash"`. Cursor overrides to `"Shell"`, Copilot CLI overrides to `"bash"`.
    fn tool_matcher(&self) -> &'static str {
        "Bash"
    }

    /// Timeout in seconds for the hook command.
    ///
    /// Default: 5 seconds (matches Claude Code defaults).
    fn hook_timeout(&self) -> u64 {
        5
    }

    /// Build a config entry JSON object for this agent's hook format.
    ///
    /// Default produces the Claude Code / Gemini / Crush format:
    /// ```json
    /// {
    ///   "matcher": "Bash",
    ///   "hooks": [{ "type": "command", "command": "<path>", "timeout": 5 }]
    /// }
    /// ```
    ///
    /// Agents with different formats (Cursor, Copilot CLI) override this method.
    fn build_config_entry(&self, hook_script_path: &str) -> serde_json::Value {
        serde_json::json!({
            "matcher": self.tool_matcher(),
            "hooks": [{
                "type": "command",
                "command": hook_script_path,
                "timeout": self.hook_timeout()
            }]
        })
    }

    /// Return `true` if `entry` is a skim hook entry in this agent's config format.
    ///
    /// Default checks for `"skim-rewrite"` substring in any nested `command` value
    /// (Claude Code / Gemini / Copilot / Crush). Cursor overrides this.
    fn is_skim_entry(&self, entry: &serde_json::Value) -> bool {
        entry
            .get("hooks")
            .and_then(|h| h.as_array())
            .is_some_and(|hooks| {
                hooks.iter().any(|hook| {
                    hook.get("command")
                        .and_then(|c| c.as_str())
                        .is_some_and(|cmd| cmd.contains("skim-rewrite"))
                })
            })
    }

    /// Upsert the skim hook entry into a parsed config JSON value in place.
    ///
    /// Removes any existing skim entry under each `hooks.<event_key>` of
    /// [`hook_event_keys`](Self::hook_event_keys), then appends the new entry
    /// there. Creates the `hooks` and event-key arrays if absent.
    ///
    /// Default implementation handles the Claude Code / Gemini / Copilot /
    /// Crush array-of-objects format. Cursor overrides this.
    fn upsert_hook(
        &self,
        config: &mut serde_json::Value,
        hook_script_path: &str,
    ) -> anyhow::Result<()> {
        let obj = config
            .as_object_mut()
            .ok_or_else(|| anyhow::anyhow!("config root is not an object"))?;

        let hooks = obj
            .entry("hooks")
            .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()))
            .as_object_mut()
            .ok_or_else(|| anyhow::anyhow!("config 'hooks' is not an object"))?;

        for event_key in self.hook_event_keys() {
            let event_arr = hooks
                .entry(event_key)
                .or_insert_with(|| serde_json::Value::Array(Vec::new()))
                .as_array_mut()
                .ok_or_else(|| anyhow::anyhow!("config 'hooks.{event_key}' is not an array"))?;

            // Remove existing skim entries (idempotent upsert)
            event_arr.retain(|e| !self.is_skim_entry(e));

            // Append new entry
            event_arr.push(self.build_config_entry(hook_script_path));
        }

        Ok(())
    }

    /// Remove all skim hook entries from a parsed config JSON value in place.
    ///
    /// Returns `true` if any entries were removed, `false` if none found.
    #[allow(dead_code)] // Default impl used by Codex (AwarenessOnly); called from test targets only
    fn remove_skim_entries(&self, config: &mut serde_json::Value) -> bool {
        let Some(hooks) = config.get_mut("hooks").and_then(|h| h.as_object_mut()) else {
            return false;
        };

        let Some(event_arr) = hooks
            .get_mut(self.hook_event_key())
            .and_then(|v| v.as_array_mut())
        else {
            return false;
        };

        let before = event_arr.len();
        event_arr.retain(|e| !self.is_skim_entry(e));
        event_arr.len() < before
    }

    /// Detect whether skim is installed in the config at `config_dir`.
    ///
    /// Reads `config_dir/<config_filename()>`, parses JSON, and checks for
    /// a skim entry under `hooks.<hook_event_key()>`.
    ///
    /// Returns `true` when the config file exists and contains a skim entry.
    /// Returns `false` on any I/O or parse error (non-fatal).
    #[allow(dead_code)] // Called from per-agent test targets only; not reachable from production binary
    fn detect_hook(&self, config_dir: &std::path::Path) -> bool {
        use crate::cmd::init::MAX_SETTINGS_SIZE;

        let config_path = config_dir.join(self.config_filename());
        let meta = match std::fs::metadata(&config_path) {
            Ok(m) => m,
            Err(_) => return false,
        };
        if meta.len() > MAX_SETTINGS_SIZE {
            return false;
        }
        let contents = match std::fs::read_to_string(&config_path) {
            Ok(c) => c,
            Err(_) => return false,
        };
        let json: serde_json::Value = match serde_json::from_str(&contents) {
            Ok(v) => v,
            Err(_) => return false,
        };

        json.get("hooks")
            .and_then(|h| h.get(self.hook_event_key()))
            .and_then(|v| v.as_array())
            .is_some_and(|entries| entries.iter().any(|e| self.is_skim_entry(e)))
    }

    /// Scan `config_dir/<config_filename()>` for non-skim hook entries in the
    /// same event bucket. Returns the command strings of any such entries.
    ///
    /// Used for collision-detection warnings during install.
    fn scan_other_hooks(&self, config_dir: &std::path::Path) -> Vec<String> {
        use crate::cmd::init::MAX_SETTINGS_SIZE;

        let config_path = config_dir.join(self.config_filename());
        let meta = match std::fs::metadata(&config_path) {
            Ok(m) => m,
            Err(_) => return Vec::new(),
        };
        if meta.len() > MAX_SETTINGS_SIZE {
            return Vec::new();
        }
        let contents = match std::fs::read_to_string(&config_path) {
            Ok(c) => c,
            Err(_) => return Vec::new(),
        };
        let json: serde_json::Value = match serde_json::from_str(&contents) {
            Ok(v) => v,
            Err(_) => return Vec::new(),
        };

        let entries = match json
            .get("hooks")
            .and_then(|h| h.get(self.hook_event_key()))
            .and_then(|v| v.as_array())
        {
            Some(arr) => arr,
            None => return Vec::new(),
        };

        let mut other = Vec::new();
        for entry in entries {
            if self.is_skim_entry(entry) {
                continue;
            }
            // Claude Code / Gemini / Crush format: nested "hooks" array with "command" field.
            if let Some(hooks) = entry.get("hooks").and_then(|h| h.as_array()) {
                for hook in hooks {
                    if let Some(cmd) = hook.get("command").and_then(|c| c.as_str()) {
                        other.push(cmd.to_string());
                    }
                }
            // Cursor flat format: top-level "command" field.
            } else if let Some(cmd) = entry.get("command").and_then(|c| c.as_str()) {
                other.push(cmd.to_string());
            // Copilot CLI format: top-level "bash" field.
            } else if let Some(cmd) = entry.get("bash").and_then(|c| c.as_str()) {
                other.push(cmd.to_string());
            }
        }
        other
    }

    /// Default no-op install. Override for agents with real hook installation.
    #[allow(dead_code)] // Default impl used by Codex (AwarenessOnly); called from test targets only
    fn install(&self, _opts: &InstallOpts) -> anyhow::Result<InstallResult> {
        Ok(InstallResult {
            script_path: None,
            config_patched: false,
        })
    }

    /// Default no-op uninstall. Override for agents with real hook removal.
    #[allow(dead_code)] // Default impl used by Codex (AwarenessOnly); called from test targets only
    fn uninstall(&self, _opts: &UninstallOpts) -> anyhow::Result<()> {
        Ok(())
    }
}

/// Shared parser for agents whose hook JSON nests the command under `tool_input.command`.
///
/// Used by Claude Code, Crush, Copilot CLI, and Gemini CLI. Cursor differs (top-level `command`).
/// Codex is awareness-only and returns `None` from `parse_input` directly.
///
/// AD-HK-1: Also extracts `session_id` from the top-level JSON field when present.
/// Claude Code emits `{ "session_id": "...", "tool_input": { "command": "..." } }`.
pub(crate) fn parse_tool_input_command(json: &serde_json::Value) -> Option<HookInput> {
    let command = json
        .get("tool_input")
        .and_then(|ti| ti.get("command"))
        .and_then(|c| c.as_str())?
        .to_string();
    // AD-HK-1: Extract session_id from top-level JSON field (Claude Code / Copilot / Gemini).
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

/// Upsert a skim hook entry into a versioned config JSON value in place.
///
/// Shared by Cursor and Copilot CLI, both of which wrap their event arrays in:
/// ```json
/// { "version": 1, "hooks": { "<event_key>": [...] } }
/// ```
///
/// The `protocol` is used to obtain `hook_event_key()`, `is_skim_entry()`, and
/// `build_config_entry()` so the caller's overrides are respected.
pub(crate) fn upsert_hook_versioned(
    config: &mut serde_json::Value,
    hook_script_path: &str,
    protocol: &dyn HookProtocol,
) -> anyhow::Result<()> {
    let obj = config
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("config root is not an object"))?;

    // Ensure version field is present.
    obj.entry("version").or_insert(serde_json::json!(1));

    let hooks = obj
        .entry("hooks")
        .or_insert_with(|| serde_json::Value::Object(serde_json::Map::new()))
        .as_object_mut()
        .ok_or_else(|| anyhow::anyhow!("config 'hooks' is not an object"))?;

    let event_arr = hooks
        .entry(protocol.hook_event_key())
        .or_insert_with(|| serde_json::Value::Array(Vec::new()))
        .as_array_mut()
        .ok_or_else(|| {
            anyhow::anyhow!(
                "config 'hooks.{}' is not an array",
                protocol.hook_event_key()
            )
        })?;

    // Remove existing skim entries (idempotent upsert).
    event_arr.retain(|e| !protocol.is_skim_entry(e));

    // Append new entry.
    event_arr.push(protocol.build_config_entry(hook_script_path));

    Ok(())
}

/// Shell-quote `s` using single quotes, escaping embedded single quotes.
///
/// Produces output suitable for embedding in a shell script.  For example:
/// - `/usr/local/bin/skim` → `'/usr/local/bin/skim'`
/// - `/path/with spaces/skim` → `'/path/with spaces/skim'`
/// - `/path/with'quote` → `'/path/with'\''quote'`
pub(crate) fn shell_single_quote(s: &str) -> String {
    let escaped = s.replace('\'', "'\\''");
    format!("'{escaped}'")
}

// ============================================================================
// Hook mode
// ============================================================================

/// The one line an installed hook script carries to declare that it was
/// installed in dev mode.
///
/// This constant is the only place the marker text exists. [`parse_mode_from_script`]
/// matches it, and any generator that later emits it must interpolate this
/// constant rather than repeat the literal — the same single-source-of-truth
/// discipline `cmd::init::script_has_pinned_marker` applies to
/// `SKIM_HOOK_BINARY`, so the written and recognised forms cannot drift apart.
///
/// A dev-pinned script keeps its REAL `SKIM_HOOK_COMMIT`. The marker declares
/// *whether the commit check applies*, never *which build wrote the script*:
/// writing a placeholder into the commit field instead would destroy the
/// build-identity handshake of ADR-004 and make a three-week-old dev install
/// indistinguishable from one made five minutes ago.
pub(crate) const HOOK_DEV_MARKER: &str = "export SKIM_HOOK_DEV=1";

/// How an installed hook script asks to be treated.
///
/// `Strict` is the absence of a declaration, so every script written before
/// this type existed — and every script whose marker is malformed — reads as
/// `Strict`. Only an exact match reaches the other variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HookMode {
    /// Normal install: the commit pin is authoritative.
    Strict,
    /// Dev-pinned install: the script declares [`HOOK_DEV_MARKER`].
    Dev,
}

impl HookMode {
    /// The mode an invocation REQUESTS, from the `--dev` flag.
    ///
    /// The single place the `bool → HookMode` mapping lives, so the predicate
    /// that decides whether the installed script needs rewriting
    /// (`DetectedState::mode_matches`) and the generator that writes it
    /// ([`generate_hook_script`]) cannot disagree about what `--dev` asked for.
    /// If they ever did, `skim init --dev` would write one artefact and then
    /// immediately judge it wrong — a reinstall on every single run.
    pub(crate) fn requested(dev_requested: bool) -> Self {
        if dev_requested {
            HookMode::Dev
        } else {
            HookMode::Strict
        }
    }
}

/// Read the [`HookMode`] that an installed hook script declares.
///
/// Recognises exactly [`HOOK_DEV_MARKER`], compared after trimming the line,
/// and nothing else. Any other spelling — `=0`, a quoted value, a commented-out
/// copy, trailing tokens — yields [`HookMode::Strict`], so a malformed marker
/// degrades to the enforcing side rather than the waiving one.
///
/// Deliberately additive: the marker is a line no other script parser looks at,
/// so a binary that has never heard of this function reads a dev-pinned script's
/// version, binary pin and commit exactly as it reads a strict one.
///
/// Recognising the declaration is NOT the same as honouring it. The marker lives
/// in the hook script, which is precisely the artefact a tamper edits, so every
/// caller must clear its own integrity gate before acting on the result (PF-016).
/// [`honour_dev_declaration`] is that gate. [`generate_hook_script`] writes the
/// marker only for [`HookMode::Dev`], inside the region the SHA-256 manifest
/// covers.
pub(crate) fn parse_mode_from_script(contents: &str) -> HookMode {
    if contents.lines().any(|line| line.trim() == HOOK_DEV_MARKER) {
        HookMode::Dev
    } else {
        HookMode::Strict
    }
}

/// Whether an installed hook script's mode declaration may be ACTED ON.
///
/// [`parse_mode_from_script`] answers "what does the script say"; this answers
/// "is the script entitled to say it". Every consumer of a dev declaration goes
/// through here, so the integrity requirement exists in exactly one place and a
/// second consumer cannot ship with a weaker one.
///
/// # Why the gate is `Verified` specifically, not "anything but `Tampered`"
///
/// Because `NoManifest` is reachable by deleting one file. `skim doctor`'s
/// integrity match returns early for `Tampered` and `Unreadable` but lets
/// `NoManifest` FALL THROUGH to the pin and currency checks (PF-016 records that
/// fall-through as deliberate), so under a "not `Tampered`" gate a script whose
/// `{hooks}/skim-{agent}.sha256` has simply gone missing — deleted by a cleanup
/// script, lost to a partial restore, or never written by a pre-manifest install
/// — would carry a marker straight into a waived commit check. `Verified` is the
/// spelling under which the declaration and the bytes it was hashed with are
/// known to be the same pair; `Unreadable` is refused for the same reason, since
/// a script that cannot be hashed declares nothing. The property being bought is
/// that the waiver cannot be reached by ACCIDENT.
///
/// # What this gate is NOT
///
/// It is not an adversarial control, and must not be read as tamper-proofing.
/// The manifest is an unsigned `sha256:<hex>  <name>` line that
/// `integrity::manifest_path` places in the same `hooks/` directory as the
/// script, and [`crate::cmd::integrity::classify_script_integrity`] compares the
/// two with no key, no signature and no out-of-band anchor. Anyone who can append
/// `export SKIM_HOOK_DEV=1` to the script can recompute and rewrite the sidecar
/// in the same breath, so `Verified` is not adversarially stronger than
/// "not `Tampered`" — it raises the bar from one command to two,
/// which is the shape PF-016 itself rejected when it refused to close a fail-open
/// with a gate whose input the attacker also controls.
///
/// That is not a hole to plug here. Write access to the hook script is already
/// arbitrary code execution on every agent tool call, so the waiver grants an
/// actor holding it nothing they did not have; there is no privilege to escalate.
/// The signal a future maintainer might want is a declaration anchored OUT OF
/// BAND — recorded under the skim cache root, keyed to the running binary's
/// canonical path plus commit, so that a write handle on `hooks/` cannot forge
/// it. Deliberately not implemented: it would buy an adversarial property nothing
/// in this design currently claims, and claiming it without building it is the
/// failure this section exists to avoid.
///
/// The `Verified` spelling mirrors the shape `skim init` already uses —
/// `install::run_install_single` computes `integrity_verified` as
/// `matches!(…, ScriptIntegrity::Verified)`, so all three non-`Verified` states
/// block the fast path there too, and the gate that waives is never the more
/// permissive of the two.
pub(crate) fn honour_dev_declaration(mode: HookMode, integrity: &ScriptIntegrity) -> bool {
    matches!(mode, HookMode::Dev) && matches!(integrity, ScriptIntegrity::Verified)
}

/// Generate a standard hook script for an agent.
///
/// Shared by all RealHook agents. The script pins the absolute, canonicalized
/// path of the generating binary as the exec target. If that binary cannot
/// start, try `skim` on PATH. If neither starts, exit 0 with no answer.
/// Use `exec` so the hook sees the agent as its parent.
///
/// The script exports:
/// - `SKIM_HOOK_VERSION` — semver of the generating binary (for version-skew checks)
/// - `SKIM_HOOK_BINARY` — absolute path of the generating binary (for path-mismatch checks)
/// - `SKIM_HOOK_COMMIT` — short git commit of the generating binary (for in-place rebuild detection)
///
/// The PATH fallback (`exec skim …`) is a safety net: if the pinned binary is
/// removed or unavailable, the hook still runs using whatever `skim` is on PATH,
/// and the binary-mismatch check in hook mode will log a warning to hook.log.
///
/// # `mode`
///
/// [`HookMode::Dev`] adds exactly one line, [`HOOK_DEV_MARKER`], and changes
/// nothing else — the version, the binary pin and the REAL commit are written
/// identically in both modes, because the marker declares *whether the commit
/// check applies*, never *which build wrote the script* (ADR-004's
/// build-identity handshake is preserved, ADR-014's amendment).
///
/// Under [`HookMode::Strict`] the interpolated line is the empty string, so the
/// output is byte-for-byte what this function produced before the parameter
/// existed. That identity is the whole of the "nothing changes without `--dev`"
/// invariant on the write side.
///
/// The marker is placed inside the region the SHA-256 manifest covers — the
/// manifest is computed from the finished file by `create_hook_script` — which
/// is what makes [`honour_dev_declaration`]'s `Verified` requirement meaningful:
/// a declaration a tamperer could append without invalidating the hash would not
/// be a declaration at all (PF-016).
///
/// # Panics
///
/// Panics if `version` or `agent_cli_name` contain shell-unsafe characters.
/// `binary_path` is single-quoted in the script, so it is safe for any path.
pub(crate) fn generate_hook_script(
    version: &str,
    agent_cli_name: &str,
    binary_path: &str,
    mode: HookMode,
) -> String {
    assert!(
        version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-'),
        "version contains unsafe characters for shell interpolation: {version}"
    );
    assert!(
        agent_cli_name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "agent_cli_name contains unsafe characters for shell interpolation: {agent_cli_name}"
    );
    // B5b: empty binary_path produces an unpinned hook script — the dangerous
    // state that `skim init` exists to eliminate. Callers must resolve the path
    // before calling this function (see `create_hook_script` in install.rs).
    assert!(
        !binary_path.is_empty(),
        "binary_path is empty — cannot generate a pinned hook script; \
         ensure current_exe() succeeded before calling generate_hook_script"
    );
    let git_commit = option_env!("SKIM_GIT_COMMIT").unwrap_or("unknown");
    // Defense-in-depth: git_commit is embedded unquoted in the script, so it must be
    // shell-safe. Hex SHAs (0-9, a-f) and "unknown" are both strictly alphanumeric.
    // This assert fires at install time (skim init) if the build system ever embeds
    // an unexpected format — catching the hazard before it reaches a user's hook file.
    assert!(
        git_commit.bytes().all(|b| b.is_ascii_alphanumeric()),
        "git_commit contains unsafe characters for shell interpolation: {git_commit}"
    );
    let quoted = shell_single_quote(binary_path);
    // Empty under `Strict`, so the format! below collapses to exactly the
    // pre-`mode` output. Built from HOOK_DEV_MARKER rather than repeating the
    // literal, so the written and the recognised forms cannot drift apart.
    let dev_declaration = match mode {
        HookMode::Strict => String::new(),
        HookMode::Dev => format!("{HOOK_DEV_MARKER}\n"),
    };
    format!(
        "#!/usr/bin/env bash\n\
         # skim-hook v{version}\n\
         # Generated by: skim init --agent {agent_cli_name} -- do not edit manually\n\
         export SKIM_HOOK_VERSION=\"{version}\"\n\
         export SKIM_HOOK_BINARY={quoted}\n\
         export SKIM_HOOK_COMMIT={git_commit}\n\
         {dev_declaration}\
         shopt -s execfail\n\
         if [ -x \"$SKIM_HOOK_BINARY\" ]; then\n\
           exec \"$SKIM_HOOK_BINARY\" rewrite --hook --agent {agent_cli_name} 2>/dev/null\n\
         fi\n\
         command -v skim >/dev/null 2>&1 || exit 0\n\
         exec skim rewrite --hook --agent {agent_cli_name} 2>/dev/null\n\
         exit 0\n"
    )
}

/// Factory: create the appropriate HookProtocol implementation for a given agent.
pub(crate) fn protocol_for_agent(kind: AgentKind) -> Box<dyn HookProtocol> {
    match kind {
        AgentKind::ClaudeCode => Box::new(claude::ClaudeCodeHook),
        AgentKind::Cursor => Box::new(cursor::CursorHook),
        AgentKind::GeminiCli => Box::new(gemini::GeminiCliHook),
        AgentKind::CopilotCli => Box::new(copilot::CopilotCliHook),
        AgentKind::CodexCli => Box::new(codex::CodexCliHook),
        AgentKind::Crush => Box::new(crush::CrushHook),
    }
}

// ============================================================================
// Unit tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_tool_input_command_valid() {
        let json = serde_json::json!({
            "tool_input": {
                "command": "cargo test --nocapture"
            }
        });
        let result = parse_tool_input_command(&json);
        assert!(result.is_some());
        assert_eq!(result.unwrap().command, "cargo test --nocapture");
    }

    #[test]
    fn test_parse_tool_input_command_missing_tool_input() {
        let json = serde_json::json!({});
        assert!(parse_tool_input_command(&json).is_none());
    }

    #[test]
    fn test_parse_tool_input_command_missing_command() {
        let json = serde_json::json!({
            "tool_input": {
                "file_path": "/tmp/test.rs"
            }
        });
        assert!(parse_tool_input_command(&json).is_none());
    }

    #[test]
    fn test_parse_tool_input_command_non_string() {
        let json = serde_json::json!({
            "tool_input": {
                "command": 42
            }
        });
        assert!(parse_tool_input_command(&json).is_none());
    }

    #[test]
    fn test_generate_hook_script_structure() {
        let script = generate_hook_script(
            "1.2.3",
            "test-agent",
            "/usr/local/bin/skim",
            HookMode::Strict,
        );
        assert!(script.starts_with("#!/usr/bin/env bash\n"));
        assert!(script.contains("# skim-hook v1.2.3"));
        assert!(script.contains("skim init --agent test-agent"));
        assert!(script.contains("SKIM_HOOK_VERSION=\"1.2.3\""));
        // Pinned format: SKIM_HOOK_BINARY, SKIM_HOOK_COMMIT, and PATH fallback.
        assert!(
            script.contains("export SKIM_HOOK_BINARY="),
            "script must export SKIM_HOOK_BINARY"
        );
        assert!(
            script.contains("export SKIM_HOOK_COMMIT="),
            "script must export SKIM_HOOK_COMMIT"
        );
        assert!(
            !script.contains("_SKIM_BIN="),
            "script must not set the redundant _SKIM_BIN local variable (D5)"
        );
        assert!(
            script.contains("exec \"$SKIM_HOOK_BINARY\" rewrite --hook --agent test-agent"),
            "script must exec via $SKIM_HOOK_BINARY directly"
        );
        // PATH fallback for when pinned binary is unavailable.
        assert!(
            script.contains("exec skim rewrite --hook --agent test-agent"),
            "script must have PATH fallback"
        );
        // Hook script must NOT prepend ~/.skim/bin to PATH. The wrapper dir
        // contains tool-name symlinks (git, cargo, …) but no `skim` symlink,
        // so the prepend cannot help `exec skim` resolve the binary. The
        // prepend was removed because it was dead code: added then immediately
        // stripped by strip_skim_wrappers_from_path() in the skim binary.
        assert!(
            !script.contains("export PATH="),
            "hook script must not modify PATH (wrapper dir has no skim binary)"
        );
    }

    #[test]
    fn test_generate_hook_script_path_with_spaces() {
        let script = generate_hook_script(
            "2.0.0",
            "claude",
            "/path/with spaces/skim",
            HookMode::Strict,
        );
        // Single-quoted path must appear in the script.
        assert!(
            script.contains("'/path/with spaces/skim'"),
            "path with spaces must be single-quoted"
        );
    }

    #[test]
    fn test_shell_single_quote_plain_path() {
        assert_eq!(
            shell_single_quote("/usr/local/bin/skim"),
            "'/usr/local/bin/skim'"
        );
    }

    #[test]
    fn test_shell_single_quote_path_with_spaces() {
        assert_eq!(
            shell_single_quote("/path/with spaces/skim"),
            "'/path/with spaces/skim'"
        );
    }

    #[test]
    fn test_shell_single_quote_embedded_single_quote() {
        assert_eq!(
            shell_single_quote("/path/with'quote"),
            "'/path/with'\\''quote'"
        );
    }

    #[test]
    #[should_panic(expected = "version contains unsafe characters")]
    fn test_generate_hook_script_rejects_unsafe_version() {
        generate_hook_script(
            "1.0.0$(evil)",
            "test-agent",
            "/usr/local/bin/skim",
            HookMode::Strict,
        );
    }

    #[test]
    #[should_panic(expected = "agent_cli_name contains unsafe characters")]
    fn test_generate_hook_script_rejects_unsafe_agent_name() {
        generate_hook_script(
            "1.0.0",
            "agent;rm -rf /",
            "/usr/local/bin/skim",
            HookMode::Strict,
        );
    }

    // ---- generate_hook_script: HookMode ----

    /// Render both modes for the same inputs, so every test below compares two
    /// scripts that differ in nothing except the mode.
    fn script_pair() -> (String, String) {
        const VERSION: &str = "2.11.0";
        const AGENT: &str = "claude-code";
        const PIN: &str = "/usr/local/bin/skim";
        (
            generate_hook_script(VERSION, AGENT, PIN, HookMode::Strict),
            generate_hook_script(VERSION, AGENT, PIN, HookMode::Dev),
        )
    }

    /// `HookMode::requested` is the only `bool → HookMode` mapping, so the
    /// predicate deciding whether to rewrite and the generator doing the writing
    /// cannot disagree about what `--dev` asked for.
    #[test]
    fn test_hook_mode_requested_maps_the_flag() {
        assert_eq!(HookMode::requested(false), HookMode::Strict);
        assert_eq!(HookMode::requested(true), HookMode::Dev);
    }

    /// PRODUCER/CONSUMER: what `--dev` writes is what commit 16's parser reads.
    /// Driven through both real functions rather than the literal, so placing the
    /// marker somewhere the parser cannot see it fails here.
    #[test]
    fn test_dev_mode_output_round_trips_through_the_parser() {
        let (strict, dev) = script_pair();
        assert_eq!(
            parse_mode_from_script(&dev),
            HookMode::Dev,
            "a script generated in dev mode must read back as Dev"
        );
        assert_eq!(
            parse_mode_from_script(&strict),
            HookMode::Strict,
            "the same inputs without dev mode must read back as Strict"
        );
    }

    /// THE INVARIANT, on the write side: `--dev` adds exactly one line and
    /// changes nothing else. Deleting the marker's own bytes from the dev output
    /// must reproduce the strict output byte-for-byte — which is also why the
    /// strict path is unreachable-by-accident: under `Strict` the interpolated
    /// declaration is the empty string, so there is no other difference to find.
    #[test]
    fn test_dev_output_is_strict_output_plus_exactly_the_marker_line() {
        let (strict, dev) = script_pair();
        assert_eq!(
            dev.replace(&format!("{HOOK_DEV_MARKER}\n"), ""),
            strict,
            "dev mode must add the marker line and change nothing else"
        );
        assert_eq!(
            dev.lines().count(),
            strict.lines().count() + 1,
            "dev mode must add exactly one line"
        );
    }

    /// ADR-014 (a): a dev install keeps its REAL build identity. The marker
    /// declares whether the commit check applies, never which build wrote the
    /// script, so a placeholder in the commit field would make a three-week-old
    /// dev install indistinguishable from one made five minutes ago.
    #[test]
    fn test_dev_mode_keeps_the_real_version_binary_and_commit_lines() {
        let (strict, dev) = script_pair();
        for line in strict.lines() {
            assert!(
                dev.lines().any(|l| l == line),
                "dev mode dropped or rewrote a strict line: {line}"
            );
        }
        let commit_line = |s: &str| {
            s.lines()
                .find(|l| l.starts_with("export SKIM_HOOK_COMMIT="))
                .map(str::to_owned)
        };
        assert!(commit_line(&strict).is_some(), "strict must pin a commit");
        assert_eq!(
            commit_line(&dev),
            commit_line(&strict),
            "the dev script must carry the same real commit, never a placeholder"
        );
    }

    /// The declaration must sit where the hash covers it. `create_hook_script`
    /// hashes the finished file, so "covered" is equivalent to "present in the
    /// generator's output" — pinned here because a marker appended after the
    /// manifest was written would be reachable by any process that can write the
    /// script, defeating `honour_dev_declaration`'s `Verified` gate (PF-016).
    #[test]
    fn test_dev_marker_is_part_of_the_generated_body_not_an_afterthought() {
        let (_, dev) = script_pair();
        assert!(
            dev.lines().any(|l| l.trim() == HOOK_DEV_MARKER),
            "the marker must be emitted by the generator, so the manifest covers it"
        );
        let marker_at = dev.find(HOOK_DEV_MARKER).expect("marker present");
        let exec_at = dev.find("exec ").expect("script must exec something");
        assert!(
            marker_at < exec_at,
            "the declaration belongs with the exports, ahead of the exec lines"
        );
    }

    // ---- parse_mode_from_script ----

    /// A script generated WITHOUT `--dev` declares nothing, so it must read as
    /// `Strict`. Asserted against the real generator rather than a hand-written
    /// fixture: this is the line that makes a future generator change visible
    /// instead of silent (PF-015 — a fixture-shaped test pins the display layer,
    /// never the acquisition layer).
    #[test]
    fn test_generated_script_declares_strict_mode() {
        let script = generate_hook_script(
            "2.11.0",
            "claude-code",
            "/usr/local/bin/skim",
            HookMode::Strict,
        );
        assert_eq!(
            parse_mode_from_script(&script),
            HookMode::Strict,
            "the strict generator writes no dev marker, so its output must read as Strict"
        );
        assert!(
            !script.contains("SKIM_HOOK_DEV"),
            "the strict generator must not mention the dev marker at all"
        );
    }

    #[test]
    fn test_parse_mode_from_script_exact_marker_is_dev() {
        let script = generate_hook_script(
            "2.11.0",
            "claude-code",
            "/usr/local/bin/skim",
            HookMode::Strict,
        );
        let dev = format!("{script}{HOOK_DEV_MARKER}\n");
        assert_eq!(parse_mode_from_script(&dev), HookMode::Dev);
    }

    /// Position is not part of the grammar: the marker is recognised wherever it
    /// sits, because a generator may place it before or after the exports.
    #[test]
    fn test_parse_mode_from_script_marker_position_is_irrelevant() {
        let first = format!("{HOOK_DEV_MARKER}\n#!/usr/bin/env bash\nexec skim\n");
        let last = format!("#!/usr/bin/env bash\nexec skim\n{HOOK_DEV_MARKER}\n");
        assert_eq!(parse_mode_from_script(&first), HookMode::Dev);
        assert_eq!(parse_mode_from_script(&last), HookMode::Dev);
    }

    /// Leading and trailing whitespace is trimmed before comparison, matching
    /// the `trim_start` tolerance the sibling script parsers already apply.
    #[test]
    fn test_parse_mode_from_script_tolerates_surrounding_whitespace() {
        let padded = format!("#!/usr/bin/env bash\n  \t{HOOK_DEV_MARKER}  \nexec skim\n");
        assert_eq!(parse_mode_from_script(&padded), HookMode::Dev);
    }

    /// Every near miss must land on `Strict`. The waiving side of this enum is
    /// reachable only by an exact match, so a mangled, partial or commented-out
    /// marker fails toward enforcement rather than away from it.
    #[test]
    fn test_parse_mode_from_script_near_misses_are_strict() {
        let near_misses = [
            "export SKIM_HOOK_DEV=0",
            "export SKIM_HOOK_DEV=",
            "export SKIM_HOOK_DEV=true",
            "export SKIM_HOOK_DEV=\"1\"",
            "export SKIM_HOOK_DEV='1'",
            "# export SKIM_HOOK_DEV=1",
            "export SKIM_HOOK_DEV=1 # dev",
            "export SKIM_HOOK_DEV=11",
            "export SKIM_HOOK_DEVX=1",
            "SKIM_HOOK_DEV=1",
            "echo export SKIM_HOOK_DEV=1",
        ];
        for line in near_misses {
            let script = format!("#!/usr/bin/env bash\n{line}\nexec skim\n");
            assert_eq!(
                parse_mode_from_script(&script),
                HookMode::Strict,
                "near miss must not be read as a dev declaration: {line}"
            );
        }
    }

    #[test]
    fn test_parse_mode_from_script_empty_is_strict() {
        assert_eq!(parse_mode_from_script(""), HookMode::Strict);
    }

    // ---- honour_dev_declaration ----

    /// The full 2×4 grid. Exactly ONE cell honours the declaration, and the test
    /// enumerates the other seven rather than spot-checking, so a future widening
    /// of the gate — to "not Tampered", or to any state a tamperer can reach —
    /// fails here instead of silently shipping (PF-016).
    #[test]
    fn test_honour_dev_declaration_requires_dev_and_verified() {
        let grid = [
            (HookMode::Dev, ScriptIntegrity::Verified, true),
            (HookMode::Dev, ScriptIntegrity::NoManifest, false),
            (HookMode::Dev, ScriptIntegrity::Tampered, false),
            (HookMode::Dev, ScriptIntegrity::Unreadable, false),
            (HookMode::Strict, ScriptIntegrity::Verified, false),
            (HookMode::Strict, ScriptIntegrity::NoManifest, false),
            (HookMode::Strict, ScriptIntegrity::Tampered, false),
            (HookMode::Strict, ScriptIntegrity::Unreadable, false),
        ];

        for (mode, integrity, expected) in grid {
            assert_eq!(
                honour_dev_declaration(mode, &integrity),
                expected,
                "honour_dev_declaration({mode:?}, {integrity:?}) must be {expected}"
            );
        }
    }

    /// The specific attack PF-016 leaves open, spelled out on its own so the
    /// reason this cell is `false` survives a refactor of the grid above:
    /// appending the marker to a script and deleting its `.sha256` sidecar
    /// yields `NoManifest`, which doctor deliberately does NOT treat as drift.
    /// A "not Tampered" gate would waive the commit check for anyone holding a
    /// write handle to the script.
    #[test]
    fn test_honour_dev_declaration_refuses_no_manifest_downgrade() {
        assert!(
            !honour_dev_declaration(HookMode::Dev, &ScriptIntegrity::NoManifest),
            "deleting the manifest must not become a way to self-assert dev mode"
        );
    }

    /// git_commit is embedded UNQUOTED in the hook script, so the safety predicate
    /// (ascii-alphanumeric only) must accept valid values and reject dangerous ones.
    ///
    /// Note: `git_commit` is a compile-time constant from `option_env!`, so it cannot
    /// be passed as a parameter to trigger the assert via `#[should_panic]`. This test
    /// instead validates the predicate directly to pin the contract.
    #[test]
    fn test_git_commit_safety_predicate() {
        // Valid: git short SHAs (hex) and the "unknown" fallback
        for valid in [
            "a9aa3e1",
            "abc123def456",
            "unknown",
            "deadbeef",
            "0123456789abcdef",
        ] {
            assert!(
                valid.bytes().all(|b| b.is_ascii_alphanumeric()),
                "'{valid}' should be safe for shell interpolation (alphanumeric only)"
            );
        }
        // Invalid: shell special chars that would break `export SKIM_HOOK_COMMIT=<value>`
        for invalid in ["abc$def", "sha;evil", "a b", "abc\n", "abc`whoami`"] {
            assert!(
                !invalid.bytes().all(|b| b.is_ascii_alphanumeric()),
                "'{invalid}' should be caught by the safety predicate"
            );
        }
    }

    // ========================================================================
    // B8: AD-HK-1 — session_id extraction in parse_tool_input_command
    // ========================================================================

    /// AD-HK-1: session_id is extracted from the top-level JSON field.
    #[test]
    fn test_parse_tool_input_command_extracts_session_id() {
        let json = serde_json::json!({
            "session_id": "my-session-abc",
            "tool_input": {
                "command": "cargo build"
            }
        });
        let result = parse_tool_input_command(&json).unwrap();
        assert_eq!(result.command, "cargo build");
        assert_eq!(result.session_id, Some("my-session-abc".to_string()));
    }

    /// AD-HK-1: session_id is None when the field is absent.
    #[test]
    fn test_parse_tool_input_command_no_session_id() {
        let json = serde_json::json!({
            "tool_input": {
                "command": "cargo test"
            }
        });
        let result = parse_tool_input_command(&json).unwrap();
        assert_eq!(result.command, "cargo test");
        assert!(
            result.session_id.is_none(),
            "session_id should be None when not in JSON"
        );
    }

    /// F8: empty string session_id is treated as None at the parse boundary.
    #[test]
    fn test_parse_tool_input_command_empty_session_id_is_none() {
        let json = serde_json::json!({
            "session_id": "",
            "tool_input": {
                "command": "cargo build"
            }
        });
        let result = parse_tool_input_command(&json).unwrap();
        assert_eq!(result.command, "cargo build");
        assert!(
            result.session_id.is_none(),
            "empty session_id should yield None at parse boundary"
        );
    }

    /// AD-HK-1: non-string session_id is treated as None (no panic).
    #[test]
    fn test_parse_tool_input_command_non_string_session_id_is_none() {
        let json = serde_json::json!({
            "session_id": 12345,
            "tool_input": {
                "command": "go test ./..."
            }
        });
        let result = parse_tool_input_command(&json).unwrap();
        assert!(
            result.session_id.is_none(),
            "non-string session_id should yield None"
        );
    }

    // ========================================================================
    // Phase 3: Config lifecycle method tests (default implementation via
    // ClaudeCodeHook which uses all defaults)
    // ========================================================================

    #[test]
    fn test_default_config_filename() {
        let hook = claude::ClaudeCodeHook;
        assert_eq!(hook.config_filename(), "settings.json");
    }

    #[test]
    fn test_default_hook_event_key() {
        let hook = claude::ClaudeCodeHook;
        assert_eq!(hook.hook_event_key(), "PreToolUse");
    }

    #[test]
    fn test_hook_event_keys_default_to_the_single_primary_key() {
        for (kind, key) in [
            (AgentKind::Cursor, "preToolUse"),
            (AgentKind::GeminiCli, "BeforeTool"),
            (AgentKind::CopilotCli, "preToolUse"),
            (AgentKind::CodexCli, "PreToolUse"),
            (AgentKind::Crush, "PreToolUse"),
        ] {
            let protocol = protocol_for_agent(kind);
            assert_eq!(protocol.hook_event_keys(), [key], "{kind:?}");
            assert_eq!(protocol.hook_event_key(), key, "{kind:?}");
        }
    }

    #[test]
    fn test_default_upsert_hook_writes_only_the_primary_event_key() {
        for (kind, key) in [
            (AgentKind::GeminiCli, "BeforeTool"),
            (AgentKind::Crush, "PreToolUse"),
        ] {
            let protocol = protocol_for_agent(kind);
            let mut config = serde_json::json!({});
            protocol
                .upsert_hook(&mut config, "/path/to/skim-rewrite.sh")
                .unwrap();

            let events: Vec<&str> = config["hooks"]
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            assert_eq!(events, [key], "{kind:?} must not gain a PostToolUse entry");
        }
    }

    #[test]
    fn test_default_tool_matcher() {
        let hook = claude::ClaudeCodeHook;
        assert_eq!(hook.tool_matcher(), "Bash");
    }

    #[test]
    fn test_default_hook_timeout() {
        let hook = claude::ClaudeCodeHook;
        assert_eq!(hook.hook_timeout(), 5);
    }

    #[test]
    fn test_default_build_config_entry() {
        let hook = claude::ClaudeCodeHook;
        let entry = hook.build_config_entry("/path/to/skim-rewrite.sh");
        assert_eq!(entry["matcher"], "Bash");
        let hooks_arr = entry["hooks"].as_array().unwrap();
        assert_eq!(hooks_arr.len(), 1);
        assert_eq!(hooks_arr[0]["type"], "command");
        assert_eq!(hooks_arr[0]["command"], "/path/to/skim-rewrite.sh");
        assert_eq!(hooks_arr[0]["timeout"], 5);
    }

    #[test]
    fn test_default_is_skim_entry_true() {
        let hook = claude::ClaudeCodeHook;
        let entry = serde_json::json!({
            "matcher": "Bash",
            "hooks": [{"type": "command", "command": "/home/.claude/hooks/skim-rewrite.sh"}]
        });
        assert!(hook.is_skim_entry(&entry));
    }

    #[test]
    fn test_default_is_skim_entry_false() {
        let hook = claude::ClaudeCodeHook;
        let entry = serde_json::json!({
            "matcher": "Bash",
            "hooks": [{"type": "command", "command": "/usr/bin/other-tool"}]
        });
        assert!(!hook.is_skim_entry(&entry));
    }

    #[test]
    fn test_default_upsert_hook_creates_entry() {
        let hook = claude::ClaudeCodeHook;
        let mut config = serde_json::json!({});
        hook.upsert_hook(&mut config, "/path/to/skim-rewrite.sh")
            .unwrap();

        let entries = config["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["matcher"], "Bash");
    }

    #[test]
    fn test_default_upsert_hook_idempotent() {
        let hook = claude::ClaudeCodeHook;
        let mut config = serde_json::json!({});
        hook.upsert_hook(&mut config, "/path/to/skim-rewrite.sh")
            .unwrap();
        hook.upsert_hook(&mut config, "/path/to/skim-rewrite.sh")
            .unwrap();

        let entries = config["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(
            entries.len(),
            1,
            "idempotent upsert should not duplicate entries"
        );
    }

    #[test]
    fn test_default_upsert_hook_preserves_other_entries() {
        let hook = claude::ClaudeCodeHook;
        let mut config = serde_json::json!({
            "hooks": {
                "PreToolUse": [{
                    "matcher": "Bash",
                    "hooks": [{"type": "command", "command": "/usr/bin/other-tool"}]
                }]
            }
        });
        hook.upsert_hook(&mut config, "/path/skim-rewrite.sh")
            .unwrap();

        let entries = config["hooks"]["PreToolUse"].as_array().unwrap();
        assert_eq!(entries.len(), 2, "should preserve non-skim entries");
    }

    #[test]
    fn test_default_remove_skim_entries_removes() {
        let hook = claude::ClaudeCodeHook;
        let mut config = serde_json::json!({
            "hooks": {
                "PreToolUse": [{
                    "matcher": "Bash",
                    "hooks": [{"type": "command", "command": "/home/.claude/hooks/skim-rewrite.sh"}]
                }]
            }
        });
        let removed = hook.remove_skim_entries(&mut config);
        assert!(removed);
        let entries = config["hooks"]["PreToolUse"].as_array().unwrap();
        assert!(entries.is_empty());
    }

    #[test]
    fn test_default_remove_skim_entries_no_match() {
        let hook = claude::ClaudeCodeHook;
        let mut config = serde_json::json!({
            "hooks": {
                "PreToolUse": [{
                    "matcher": "Bash",
                    "hooks": [{"type": "command", "command": "/usr/bin/other-tool"}]
                }]
            }
        });
        let removed = hook.remove_skim_entries(&mut config);
        assert!(!removed);
    }

    #[test]
    fn test_default_detect_hook_installed() {
        let dir = tempfile::TempDir::new().unwrap();
        let config_dir = dir.path();
        let config = serde_json::json!({
            "hooks": {
                "PreToolUse": [{
                    "matcher": "Bash",
                    "hooks": [{"type": "command", "command": config_dir.join("hooks/skim-rewrite.sh").to_str().unwrap()}]
                }]
            }
        });
        std::fs::write(
            config_dir.join("settings.json"),
            serde_json::to_string_pretty(&config).unwrap(),
        )
        .unwrap();

        let hook = claude::ClaudeCodeHook;
        assert!(hook.detect_hook(config_dir));
    }

    #[test]
    fn test_default_detect_hook_not_installed() {
        let dir = tempfile::TempDir::new().unwrap();
        let config_dir = dir.path();
        let config = serde_json::json!({ "theme": "dark" });
        std::fs::write(
            config_dir.join("settings.json"),
            serde_json::to_string_pretty(&config).unwrap(),
        )
        .unwrap();

        let hook = claude::ClaudeCodeHook;
        assert!(!hook.detect_hook(config_dir));
    }

    #[test]
    fn test_default_detect_hook_missing_file() {
        let dir = tempfile::TempDir::new().unwrap();
        let hook = claude::ClaudeCodeHook;
        assert!(
            !hook.detect_hook(dir.path()),
            "missing config file should return false"
        );
    }

    #[test]
    fn test_default_scan_other_hooks_empty_when_only_skim() {
        let dir = tempfile::TempDir::new().unwrap();
        let config_dir = dir.path();
        let config = serde_json::json!({
            "hooks": {
                "PreToolUse": [{
                    "matcher": "Bash",
                    "hooks": [{"type": "command", "command": "/home/.claude/hooks/skim-rewrite.sh"}]
                }]
            }
        });
        std::fs::write(
            config_dir.join("settings.json"),
            serde_json::to_string_pretty(&config).unwrap(),
        )
        .unwrap();

        let hook = claude::ClaudeCodeHook;
        let others = hook.scan_other_hooks(config_dir);
        assert!(others.is_empty(), "only skim entry should return empty vec");
    }

    #[test]
    fn test_default_scan_other_hooks_returns_non_skim() {
        let dir = tempfile::TempDir::new().unwrap();
        let config_dir = dir.path();
        let config = serde_json::json!({
            "hooks": {
                "PreToolUse": [
                    {
                        "matcher": "Bash",
                        "hooks": [{"type": "command", "command": "/home/.claude/hooks/skim-rewrite.sh"}]
                    },
                    {
                        "matcher": "Bash",
                        "hooks": [{"type": "command", "command": "/usr/bin/other-security-hook"}]
                    }
                ]
            }
        });
        std::fs::write(
            config_dir.join("settings.json"),
            serde_json::to_string_pretty(&config).unwrap(),
        )
        .unwrap();

        let hook = claude::ClaudeCodeHook;
        let others = hook.scan_other_hooks(config_dir);
        assert_eq!(others, vec!["/usr/bin/other-security-hook"]);
    }

    // ========================================================================
    // upsert_hook_versioned — direct unit tests for the shared DRY helper
    // ========================================================================

    /// upsert_hook_versioned creates a versioned config from scratch.
    #[test]
    fn test_upsert_hook_versioned_creates_from_empty() {
        let mut config = serde_json::json!({});
        let hook = cursor::CursorHook;
        upsert_hook_versioned(&mut config, "/path/to/skim-rewrite.sh", &hook).unwrap();

        assert_eq!(config["version"], 1);
        let arr = config["hooks"]["preToolUse"].as_array().unwrap();
        assert_eq!(arr.len(), 1);
        assert_eq!(arr[0]["command"], "/path/to/skim-rewrite.sh");
    }

    /// upsert_hook_versioned is idempotent: a second call replaces the existing entry.
    #[test]
    fn test_upsert_hook_versioned_idempotent() {
        let mut config = serde_json::json!({});
        let hook = cursor::CursorHook;
        upsert_hook_versioned(&mut config, "/path/to/skim-rewrite.sh", &hook).unwrap();
        upsert_hook_versioned(&mut config, "/path/to/skim-rewrite.sh", &hook).unwrap();

        let arr = config["hooks"]["preToolUse"].as_array().unwrap();
        assert_eq!(arr.len(), 1, "idempotent upsert must not duplicate entries");
    }

    /// upsert_hook_versioned preserves pre-existing non-skim entries.
    #[test]
    fn test_upsert_hook_versioned_preserves_other_entries() {
        let other_entry = serde_json::json!({
            "command": "/usr/bin/other-hook",
            "matcher": "Shell",
            "timeout": 10
        });
        let mut config = serde_json::json!({
            "version": 1,
            "hooks": { "preToolUse": [other_entry] }
        });
        let hook = cursor::CursorHook;
        upsert_hook_versioned(&mut config, "/path/to/skim-rewrite.sh", &hook).unwrap();

        let arr = config["hooks"]["preToolUse"].as_array().unwrap();
        assert_eq!(arr.len(), 2, "non-skim entry must be preserved");
        let commands: Vec<&str> = arr.iter().filter_map(|e| e["command"].as_str()).collect();
        assert!(commands.contains(&"/usr/bin/other-hook"));
        assert!(commands.contains(&"/path/to/skim-rewrite.sh"));
    }

    /// upsert_hook_versioned errors when config root is not an object.
    #[test]
    fn test_upsert_hook_versioned_errors_on_non_object_root() {
        let mut config = serde_json::json!([]);
        let hook = cursor::CursorHook;
        let result = upsert_hook_versioned(&mut config, "/path/to/skim-rewrite.sh", &hook);
        assert!(result.is_err(), "non-object root must return an error");
    }

    // ========================================================================
    // scan_other_hooks — Cursor flat "command" and Copilot flat "bash" formats
    // ========================================================================

    /// Cursor flat format: scan_other_hooks extracts top-level "command" from
    /// a non-skim entry in hooks.json.
    #[test]
    fn test_scan_other_hooks_cursor_flat_command_format() {
        let dir = tempfile::TempDir::new().unwrap();
        let config_dir = dir.path();
        // Cursor uses hooks.json with a versioned wrapper and flat entries
        // where each entry has a top-level "command" field.
        let config = serde_json::json!({
            "version": 1,
            "hooks": {
                "preToolUse": [
                    {
                        "command": "/home/user/.cursor/hooks/skim-rewrite.sh",
                        "matcher": "Shell",
                        "timeout": 5
                    },
                    {
                        "command": "/usr/bin/other-cursor-hook",
                        "matcher": "Shell",
                        "timeout": 10
                    }
                ]
            }
        });
        std::fs::write(
            config_dir.join("hooks.json"),
            serde_json::to_string_pretty(&config).unwrap(),
        )
        .unwrap();

        let hook = cursor::CursorHook;
        let others = hook.scan_other_hooks(config_dir);
        assert_eq!(
            others,
            vec!["/usr/bin/other-cursor-hook"],
            "scan_other_hooks must extract non-skim entries via flat 'command' field"
        );
    }

    /// Copilot CLI format: scan_other_hooks extracts top-level "bash" from
    /// a non-skim entry in settings.json.
    #[test]
    fn test_scan_other_hooks_copilot_flat_bash_format() {
        let dir = tempfile::TempDir::new().unwrap();
        let config_dir = dir.path();
        // Copilot CLI uses settings.json with a versioned wrapper and flat entries
        // where each entry has a top-level "bash" field instead of "command".
        let config = serde_json::json!({
            "version": 1,
            "hooks": {
                "preToolUse": [
                    {
                        "type": "command",
                        "bash": "/home/user/.copilot/hooks/skim-rewrite.sh",
                        "matcher": "bash",
                        "timeoutSec": 5
                    },
                    {
                        "type": "command",
                        "bash": "/usr/bin/other-copilot-hook",
                        "matcher": "bash",
                        "timeoutSec": 10
                    }
                ]
            }
        });
        std::fs::write(
            config_dir.join("settings.json"),
            serde_json::to_string_pretty(&config).unwrap(),
        )
        .unwrap();

        let hook = copilot::CopilotCliHook;
        let others = hook.scan_other_hooks(config_dir);
        assert_eq!(
            others,
            vec!["/usr/bin/other-copilot-hook"],
            "scan_other_hooks must extract non-skim entries via flat 'bash' field"
        );
    }
}
