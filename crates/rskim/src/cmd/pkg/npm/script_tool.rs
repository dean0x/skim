//! Package.json script tool detection for `npm test` and `npm run` delegation.
//!
//! Resolves the underlying tool used by an npm script so that the correct
//! parser can be selected for the script's output.
//!
//! # Design
//!
//! `resolve_script` walks up from the current directory looking for a
//! `package.json` file, then extracts the script body for the given name.
//! `extract_tool` tokenizes the script body and identifies the first
//! recognised tool binary.
//!
//! All I/O errors are treated as `None` (graceful degradation). When the tool
//! cannot be identified the caller falls back to raw passthrough.

use std::collections::HashMap;
use std::path::Path;

/// Maximum `package.json` size accepted for reading (16 MiB).
///
/// Real-world package.json files are kilobytes. A 16 MiB cap prevents
/// accidental memory pressure from malformed or adversarial inputs while
/// still being far above any legitimate file size.
const MAX_PKG_JSON_BYTES: u64 = 16 * 1024 * 1024;

/// Known tools that `npm run`/`npm test` can delegate to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ScriptTool {
    Vitest,
    Jest,
    Eslint,
    Biome,
    Prettier,
    Oxlint,
    Tsc,
    Unknown,
}

/// A script of `package.json`.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct NpmScript {
    /// The command line.
    body: String,
    /// Whether npm runs a `pre` or a `post` script with it.
    has_hooks: bool,
}

impl NpmScript {
    /// See [`extract_tool`].
    pub(super) fn tool(&self) -> ScriptTool {
        extract_tool(&self.body)
    }

    /// Whether one of its commands is a test runner that skim knows.
    pub(super) fn runs_tests(&self) -> bool {
        split_shell_ops(&self.body)
            .filter_map(segment_tool)
            .any(|tool| matches!(tool, ScriptTool::Vitest | ScriptTool::Jest))
    }

    /// Whether the script has only one command. If not, a failure can come from
    /// another command than [`NpmScript::tool`].
    pub(super) fn is_one_command(&self) -> bool {
        !self.has_hooks
            && !self.body.contains(['&', '|', ';', '\n', '`'])
            && !self.body.contains("$(")
            && !self.body.contains("npm run")
    }
}

/// Walk up the directory tree from `start_dir`, find the first `package.json`,
/// and return the script named `name`.
///
/// Returns `None` when:
/// - No `package.json` is found within 20 levels.
/// - The file cannot be read or parsed as JSON.
/// - The file exceeds [`MAX_PKG_JSON_BYTES`].
/// - The script does not exist in the `scripts` map.
///
/// Errors are logged to stderr when `SKIM_DEBUG` is enabled.
pub(super) fn resolve_script(start_dir: &Path, name: &str) -> Option<NpmScript> {
    let mut dir = start_dir.to_path_buf();
    for _ in 0..20 {
        let candidate = dir.join("package.json");
        if candidate.is_file() {
            return try_parse_script(&candidate, name);
        }
        if !dir.pop() {
            break;
        }
    }
    crate::debug_log!(
        "skim: script_tool: no package.json found starting from {}",
        start_dir.display()
    );
    None
}

/// Targeted deserialisation type: only captures the `scripts` map.
///
/// Using a specific struct instead of `serde_json::Value` avoids allocating
/// the full DOM for large package.json files — only the `scripts` object is
/// materialised.
#[derive(serde::Deserialize)]
struct PkgScripts {
    #[serde(default)]
    scripts: HashMap<String, String>,
}

/// Read `path`, enforce the size cap, parse JSON, and return the named script.
///
/// The size cap is enforced with a capped read (`Read::take`) rather than a
/// separate `metadata()` call. This closes the TOCTOU window that existed when
/// `metadata()` and `read_to_string()` were two separate filesystem operations:
/// between those calls a file could be replaced with an oversized file and the
/// check would not apply to what was actually read.
///
/// If the file exceeds [`MAX_PKG_JSON_BYTES`] the read yields more than that
/// many bytes and `None` is returned.
///
/// Extracted from [`resolve_script`] to reduce nesting depth. All failures
/// return `None` with an optional debug log.
fn try_parse_script(path: &std::path::Path, name: &str) -> Option<NpmScript> {
    use std::io::Read as _;

    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) => {
            crate::debug_log!("skim: script_tool: failed to open {}: {e}", path.display());
            return None;
        }
    };

    // Read at most MAX_PKG_JSON_BYTES + 1 bytes. If we get more than the cap,
    // the file is oversized and we reject it — no separate metadata() call needed.
    let cap = MAX_PKG_JSON_BYTES as usize;
    let mut buf = Vec::with_capacity(cap.min(65_536));
    if let Err(e) = file.take(MAX_PKG_JSON_BYTES + 1).read_to_end(&mut buf) {
        crate::debug_log!("skim: script_tool: failed to read {}: {e}", path.display());
        return None;
    }

    if buf.len() > cap {
        crate::debug_log!(
            "skim: script_tool: skipping oversized package.json (> {} cap): {}",
            MAX_PKG_JSON_BYTES,
            path.display()
        );
        return None;
    }

    let text = match std::str::from_utf8(&buf) {
        Ok(s) => s,
        Err(e) => {
            crate::debug_log!(
                "skim: script_tool: package.json is not valid UTF-8 at {}: {e}",
                path.display()
            );
            return None;
        }
    };

    let pkg: PkgScripts = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => {
            crate::debug_log!("skim: script_tool: failed to parse {}: {e}", path.display());
            return None;
        }
    };

    let body = pkg.scripts.get(name)?.clone();
    let has_hooks = ["pre", "post"]
        .iter()
        .any(|hook| pkg.scripts.contains_key(&format!("{hook}{name}")));
    Some(NpmScript { body, has_hooks })
}

/// Split `script` on shell compound operators (`&&`, `||`, `;`).
///
/// Single `&` (background operator) is intentionally **not** treated as a
/// separator: `"cmd &"` should remain one segment so its tool is still found.
/// The char-level `split(['&', '|', ';'])` approach mis-handles this by
/// splitting on each individual character, which works by accident for `&&`
/// and `||` only because the empty string between them is filtered out.
///
/// This function scans left-to-right and emits a slice at each `&&`, `||`, or
/// `;` boundary, skipping the operator itself. Single `&` or `|` advances the
/// cursor without splitting.
fn split_shell_ops(script: &str) -> impl Iterator<Item = &str> {
    let mut segments: Vec<&str> = Vec::new();
    let bytes = script.as_bytes();
    let len = bytes.len();
    let mut start = 0usize;
    let mut i = 0usize;

    while i < len {
        let op_len = if i + 1 < len
            && ((bytes[i] == b'&' && bytes[i + 1] == b'&')
                || (bytes[i] == b'|' && bytes[i + 1] == b'|'))
        {
            Some(2)
        } else if bytes[i] == b';' {
            Some(1)
        } else {
            None
        };

        if let Some(n) = op_len {
            // `start..i` is always on a valid UTF-8 boundary: all split points
            // are ASCII bytes (&&, ||, ;), which are single-byte code points.
            let segment = &script[start..i];
            if !segment.trim().is_empty() {
                segments.push(segment);
            }
            i += n;
            start = i;
        } else {
            i += 1;
        }
    }

    // Final segment after the last operator (or the whole string if no ops).
    let tail = &script[start..];
    if !tail.trim().is_empty() {
        segments.push(tail);
    }

    segments.into_iter()
}

/// Identify the first recognised tool of a shell script body.
///
/// The function splits the script on compound operators (`&&`, `||`, `;`) and
/// returns the first recognised tool found across all segments (see
/// [`segment_tool`]), or `ScriptTool::Unknown` when nothing is recognised.
pub(super) fn extract_tool(script: &str) -> ScriptTool {
    // Single `&` is NOT a separator.
    split_shell_ops(script)
        .find_map(segment_tool)
        .unwrap_or(ScriptTool::Unknown)
}

/// Tokenize one command and identify its tool:
/// 1. Splits on whitespace.
/// 2. Skips env assignments (`KEY=VALUE` tokens that contain `=` and do not
///    start with `-`).
/// 3. Skips known wrappers: `cross-env`, `env`, `npx`, `pnpx`, `bunx`, `node`.
/// 4. Extracts the file-stem of the first remaining token (handles
///    `node_modules/.bin/vitest` → `vitest`).
/// 5. Matches the stem against known tool names.
fn segment_tool(segment: &str) -> Option<ScriptTool> {
    // Wrappers that precede the actual tool binary.
    const WRAPPERS: &[&str] = &["cross-env", "env", "npx", "pnpx", "bunx", "node"];

    let command = segment.split_whitespace().find(|token| {
        let assignment = token.contains('=') && !token.starts_with('-');
        !assignment && !WRAPPERS.contains(token)
    })?;
    // The file stem (last path component), without an extension that a launcher
    // may keep.
    let stem = command.rsplit('/').next().unwrap_or(command);
    let stem = [".js", ".mjs", ".cjs"]
        .iter()
        .find_map(|extension| stem.strip_suffix(extension))
        .unwrap_or(stem);

    match stem {
        "vitest" => Some(ScriptTool::Vitest),
        "jest" => Some(ScriptTool::Jest),
        "eslint" => Some(ScriptTool::Eslint),
        "biome" => Some(ScriptTool::Biome),
        "prettier" => Some(ScriptTool::Prettier),
        "oxlint" => Some(ScriptTool::Oxlint),
        "tsc" => Some(ScriptTool::Tsc),
        _ => None,
    }
}

// ============================================================================
// Tests
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    // ========================================================================
    // extract_tool tests
    // ========================================================================

    #[test]
    fn test_extract_tool_vitest_bare() {
        assert_eq!(extract_tool("vitest"), ScriptTool::Vitest);
    }

    #[test]
    fn test_extract_tool_jest_bare() {
        assert_eq!(extract_tool("jest"), ScriptTool::Jest);
    }

    #[test]
    fn test_extract_tool_eslint_bare() {
        assert_eq!(extract_tool("eslint src/"), ScriptTool::Eslint);
    }

    #[test]
    fn test_extract_tool_biome_bare() {
        assert_eq!(extract_tool("biome check ."), ScriptTool::Biome);
    }

    #[test]
    fn test_extract_tool_prettier_bare() {
        assert_eq!(extract_tool("prettier --check src/"), ScriptTool::Prettier);
    }

    #[test]
    fn test_extract_tool_oxlint_bare() {
        assert_eq!(extract_tool("oxlint src/"), ScriptTool::Oxlint);
    }

    #[test]
    fn test_extract_tool_tsc_bare() {
        assert_eq!(extract_tool("tsc --noEmit"), ScriptTool::Tsc);
    }

    #[test]
    fn test_extract_tool_npx_prefix() {
        assert_eq!(extract_tool("npx vitest"), ScriptTool::Vitest);
    }

    #[test]
    fn test_extract_tool_cross_env_prefix() {
        assert_eq!(
            extract_tool("cross-env NODE_ENV=test vitest"),
            ScriptTool::Vitest
        );
    }

    #[test]
    fn test_extract_tool_env_assignment_skipped() {
        assert_eq!(extract_tool("NODE_ENV=test vitest"), ScriptTool::Vitest);
    }

    #[test]
    fn test_extract_tool_bin_path() {
        assert_eq!(
            extract_tool("node_modules/.bin/vitest --run"),
            ScriptTool::Vitest
        );
    }

    #[test]
    fn test_extract_tool_compound_first_recognised_wins() {
        // tsc is recognised first; vitest in the second segment is not reached.
        assert_eq!(extract_tool("tsc --noEmit && vitest"), ScriptTool::Tsc);
    }

    #[test]
    fn test_extract_tool_compound_semicolon() {
        assert_eq!(extract_tool("echo start; jest"), ScriptTool::Jest);
    }

    #[test]
    fn test_extract_tool_compound_or() {
        assert_eq!(extract_tool("vitest || echo failed"), ScriptTool::Vitest);
    }

    #[test]
    fn test_extract_tool_unknown() {
        assert_eq!(extract_tool("node scripts/custom.js"), ScriptTool::Unknown);
    }

    #[test]
    fn test_extract_tool_empty() {
        assert_eq!(extract_tool(""), ScriptTool::Unknown);
    }

    #[test]
    fn test_extract_tool_js_extension_stripped() {
        // Launchers sometimes keep the .js extension.
        assert_eq!(
            extract_tool("node_modules/.bin/vitest.js --run"),
            ScriptTool::Vitest
        );
    }

    #[test]
    fn test_extract_tool_bunx_prefix() {
        assert_eq!(extract_tool("bunx vitest"), ScriptTool::Vitest);
    }

    #[test]
    fn test_extract_tool_single_ampersand_not_separator() {
        // Single `&` is the shell background operator — treat the whole
        // expression as one segment so the tool before `&` is still found.
        assert_eq!(extract_tool("vitest &"), ScriptTool::Vitest);
    }

    #[test]
    fn test_extract_tool_single_pipe_not_separator() {
        // Single `|` is a pipe — treat the whole expression as one segment.
        assert_eq!(extract_tool("vitest | tee output.log"), ScriptTool::Vitest);
    }

    // ========================================================================
    // split_shell_ops tests
    // ========================================================================

    #[test]
    fn test_split_shell_ops_double_ampersand() {
        let parts: Vec<&str> = split_shell_ops("a && b").collect();
        assert_eq!(parts, vec!["a ", " b"]);
    }

    #[test]
    fn test_split_shell_ops_double_pipe() {
        let parts: Vec<&str> = split_shell_ops("a || b").collect();
        assert_eq!(parts, vec!["a ", " b"]);
    }

    #[test]
    fn test_split_shell_ops_semicolon() {
        let parts: Vec<&str> = split_shell_ops("a; b").collect();
        assert_eq!(parts, vec!["a", " b"]);
    }

    #[test]
    fn test_split_shell_ops_single_ampersand_no_split() {
        // Single `&` must NOT produce a split.
        let parts: Vec<&str> = split_shell_ops("cmd &").collect();
        assert_eq!(parts, vec!["cmd &"]);
    }

    #[test]
    fn test_split_shell_ops_empty() {
        let parts: Vec<&str> = split_shell_ops("").collect();
        assert!(parts.is_empty());
    }

    #[test]
    fn test_split_shell_ops_no_operators() {
        let parts: Vec<&str> = split_shell_ops("vitest --run").collect();
        assert_eq!(parts, vec!["vitest --run"]);
    }

    // ========================================================================
    // resolve_script tests (filesystem-based)
    // ========================================================================

    #[test]
    fn test_resolve_script_found() {
        let dir = tempfile::tempdir().unwrap();
        let pkg = dir.path().join("package.json");
        std::fs::write(
            &pkg,
            r#"{"scripts": {"test": "vitest --run", "lint": "eslint src/"}}"#,
        )
        .unwrap();

        assert_eq!(
            resolve_script(dir.path(), "test"),
            Some(script("vitest --run"))
        );
        assert_eq!(
            resolve_script(dir.path(), "lint"),
            Some(script("eslint src/"))
        );
    }

    #[test]
    fn test_resolve_script_missing_name() {
        let dir = tempfile::tempdir().unwrap();
        let pkg = dir.path().join("package.json");
        std::fs::write(&pkg, r#"{"scripts": {"build": "tsc"}}"#).unwrap();

        assert_eq!(resolve_script(dir.path(), "test"), None);
    }

    #[test]
    fn test_resolve_script_walks_up() {
        let parent = tempfile::tempdir().unwrap();
        let child = parent.path().join("src");
        std::fs::create_dir(&child).unwrap();
        std::fs::write(
            parent.path().join("package.json"),
            r#"{"scripts": {"test": "jest"}}"#,
        )
        .unwrap();

        assert_eq!(resolve_script(&child, "test"), Some(script("jest")));
    }

    #[test]
    fn test_resolve_script_no_package_json() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(resolve_script(dir.path(), "test"), None);
    }

    #[test]
    fn test_resolve_script_invalid_json() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("package.json"), "not json").unwrap();
        assert_eq!(resolve_script(dir.path(), "test"), None);
    }

    #[test]
    fn test_resolve_script_no_scripts_key() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("package.json"), r#"{"name": "my-app"}"#).unwrap();
        assert_eq!(resolve_script(dir.path(), "test"), None);
    }

    #[test]
    fn test_resolve_script_oversized_rejected() {
        // Verify the 16 MiB constant is correct.
        assert_eq!(MAX_PKG_JSON_BYTES, 16 * 1024 * 1024);

        // Write a file that is exactly one byte over the cap so the rejection
        // path in try_parse_script is exercised.  The content does not need to
        // be valid JSON — the size check runs before parsing.
        let dir = tempfile::tempdir().unwrap();
        let oversized: Vec<u8> = vec![b'x'; MAX_PKG_JSON_BYTES as usize + 1];
        std::fs::write(dir.path().join("package.json"), &oversized).unwrap();
        assert_eq!(resolve_script(dir.path(), "test"), None);
    }

    #[test]
    fn test_resolve_script_exactly_at_cap_accepted() {
        // A file whose byte count equals the cap exactly must NOT be rejected.
        let dir = tempfile::tempdir().unwrap();
        // Build a package.json that is padded to exactly MAX_PKG_JSON_BYTES with
        // whitespace inside the JSON string value so serde still parses it.
        let payload = r#"{"scripts":{"test":"jest"}}"#;
        let padding = MAX_PKG_JSON_BYTES as usize - payload.len();
        let mut content = String::with_capacity(MAX_PKG_JSON_BYTES as usize);
        content.push_str(payload);
        content.extend(std::iter::repeat_n(' ', padding));
        assert_eq!(content.len(), MAX_PKG_JSON_BYTES as usize);
        std::fs::write(dir.path().join("package.json"), content.as_bytes()).unwrap();
        assert_eq!(resolve_script(dir.path(), "test"), Some(script("jest")));
    }

    fn script(body: &str) -> NpmScript {
        NpmScript {
            body: body.to_string(),
            has_hooks: false,
        }
    }

    #[test]
    fn test_resolve_script_sees_the_hooks_of_a_script() {
        let dir = tempfile::tempdir().unwrap();
        for (hook, has_hooks) in [("pretest", true), ("posttest", true), ("prebuild", false)] {
            let package = serde_json::json!({ "scripts": { "test": "jest", hook: "tsc" } });
            std::fs::write(dir.path().join("package.json"), package.to_string()).unwrap();
            let found = resolve_script(dir.path(), "test").unwrap();
            assert_eq!(found.has_hooks, has_hooks, "{hook}");
            assert_eq!(found.is_one_command(), !has_hooks, "{hook}");
        }
    }

    #[test]
    fn test_is_one_command() {
        assert!(script("cross-env CI=1 vitest run --reporter=json").is_one_command());
        for body in [
            "eslint . && jest",
            "eslint .; jest",
            "eslint . || true",
            "eslint . | tee log",
            "eslint . & jest",
            "eslint $(git ls-files)",
            "eslint . --rule `cat rule`",
            "npx npm run lint",
        ] {
            assert!(!script(body).is_one_command(), "{body}");
        }
    }

    #[test]
    fn test_runs_tests_in_any_command() {
        assert!(script("eslint . && CI=1 jest").runs_tests());
        assert!(!script("eslint jest.config.js").runs_tests());
    }
}
