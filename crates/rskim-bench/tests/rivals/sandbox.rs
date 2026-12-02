use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::PermissionsExt,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use rskim_bench::rivals::arms::Arm;
use tree_sitter::{Parser, Query, QueryCursor, StreamingIterator};

use super::{Fixture, capture, json};

#[test]
fn changed_ast_grep_config_stops_the_run_before_the_next_trial() -> Result<()> {
    let f = Fixture::new()?;
    let calls = f.path("ast-grep.calls");
    let log = calls.display().to_string().replace('\'', "'\\''");
    let version = "ast-grep fixture";
    let hash = f.script(
        "tools/ast-grep/ast-grep",
        version,
        "",
        &format!(
            "printf 'TRIAL\\n' >> '{log}'\n[ \"$2\" = -c ] || exit 98\n/bin/chmod u+w \"$3\" || exit 98\nprintf 'ruleDirs: {{}}\\n' > \"$3\" || exit 98\nexit 7"
        ),
    )?;
    let pins = f.pin_tool("ast-grep", &hash, version)?;

    let result = f.run_pinned(&pins, &[Arm::AstGrep]);

    assert_eq!(fs::read_to_string(calls)?, "TRIAL\n");
    assert_eq!(
        result.err().map(|error| error.to_string()).as_deref(),
        Some("ast-grep config changed")
    );
    f.no_reports();
    Ok(())
}

#[test]
fn config_changes_after_arm_start_prevent_publication() -> Result<()> {
    let f = Fixture::new()?;
    f.skim(
        "",
        "/bin/chmod u+w .git/config && printf '# test edit\\n' >> .git/config\nexit 7",
    )?;
    let output = capture(f.cli("skim"))?;
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        String::from_utf8(output.stderr)?,
        "rivals: repository config changed\n"
    );
    f.no_reports();
    assert!(f.path("corpus/skim.rivals-modes").is_file());
    Ok(())
}

#[test]
fn arm_cannot_write_directly_and_modes_return_after_success_and_arm_error() -> Result<()> {
    let f = Fixture::new()?;
    let root = f.path("corpus/skim");
    let pack = fs::read_dir(root.join(".git/objects/pack"))?
        .collect::<std::io::Result<Vec<_>>>()?
        .into_iter()
        .find(|entry| entry.path().extension().is_some_and(|ext| ext == "pack"))
        .ok_or_else(|| anyhow::anyhow!("fixture pack missing"))?
        .path();
    fs::set_permissions(&pack, fs::Permissions::from_mode(0o444))?;
    let control = [
        root.join(".git/config"),
        root.join(".git/hooks"),
        root.join(".git/info/exclude"),
        root.clone(),
        pack,
    ];
    let original = control
        .iter()
        .map(|path| mode(path))
        .collect::<Result<Vec<_>>>()?;
    let refute_writes = r#"
for target in .git/config .git/hooks/test.sample .git/info/exclude untracked; do
  if (printf 'fixture\n' >> "$target") 2>/dev/null; then exit 98; fi
done
if [ "${RIVALS_TEST_SENTINEL+x}" = x ] || ! test -c /dev/stdin; then exit 99; fi
"#;
    for (body, reason) in [
        (
            "for query; do :; done\nprintf 'skim search: no match for \"%s\" (2 files searched, 0 left out)\\n' \"$query\" >&2\nexit 1",
            None,
        ),
        ("exit 7", Some("exit 7")),
    ] {
        f.skim("", &format!("{refute_writes}\n{body}"))?;
        let mut cmd = f.cli("skim");
        cmd.env("RIVALS_TEST_SENTINEL", "fixture-only");
        let output = capture(cmd)?;
        assert_eq!(
            output.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let report = json(&f.path("out/rivals.json"))?;
        let rows = report["rows"]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("missing rows"))?;
        assert_eq!(rows.len(), 14);
        assert!(rows.iter().all(|row| row["arm_error"].as_str() == reason));
        let after = control
            .iter()
            .map(|path| mode(path))
            .collect::<Result<Vec<_>>>()?;
        assert_eq!(after, original);
        assert!(!f.path("corpus/skim.rivals-modes").exists());
    }
    Ok(())
}

fn mode(path: &Path) -> Result<u32> {
    Ok(fs::symlink_metadata(path)?.permissions().mode() & 0o777)
}

#[test]
fn fresh_check_refuses_an_extra_key_before_reading_the_index() -> Result<()> {
    let f = Fixture::new()?;
    // A detached config read works even though normal clone verification cannot read this index.
    writeln!(
        OpenOptions::new()
            .append(true)
            .open(f.path("corpus/skim/.git/config"))?,
        "[core]\nfsmonitor = true"
    )?;
    f.write("corpus/skim/.git/index", "fixture: not a git index")?;
    f.skim("", "exit 99")?;
    let output = capture(f.cli("skim"))?;
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        String::from_utf8(output.stderr)?,
        "rivals: repository config not fresh\n"
    );
    f.no_reports();
    assert!(!f.path("corpus/skim.rivals-modes").exists());
    Ok(())
}

struct DirectCalls {
    parser: Parser,
    non_code: Query,
    calls: regex::bytes::Regex,
}

impl DirectCalls {
    fn new() -> Result<Self> {
        let rust = tree_sitter_rust::LANGUAGE.into();
        let mut parser = Parser::new();
        parser.set_language(&rust)?;
        // Use the Rust grammar to cover nested comments, raw strings and escapes.
        let non_code = Query::new(
            &rust,
            "[(line_comment) (block_comment) (string_literal) (raw_string_literal) (char_literal)] @blank",
        )?;
        let calls = regex::bytes::Regex::new(r"(?:\.|::)\s*(spawn|output|status)\s*\(")?;
        Ok(Self {
            parser,
            non_code,
            calls,
        })
    }

    fn is_match(&mut self, source: &str) -> Result<bool> {
        let tree = self.parser.parse(source, None).context("no Rust parse")?;
        // Scan the full source even if the grammar has to recover from new Rust syntax.
        ensure!(
            tree.root_node().end_byte() == source.len(),
            "incomplete Rust parse"
        );
        let mut masked = source.as_bytes().to_vec();
        let mut cursor = QueryCursor::new();
        let mut captures = cursor.captures(&self.non_code, tree.root_node(), source.as_bytes());
        // Each capture has one nonempty span. Allow one more step for the end.
        for _ in 0..=source.len() {
            let Some((matched, index)) = captures.next() else {
                return Ok(self.calls.is_match(&masked));
            };
            let range = matched.captures[*index].node.byte_range();
            masked[range].fill(b' ');
        }
        anyhow::bail!("spawn scan exceeded its capture bound")
    }
}

#[test]
fn spawn_scan_detects_methods_and_associated_calls() -> Result<()> {
    let mut calls = DirectCalls::new()?;
    for source in [
        "cmd.spawn();",
        "cmd.output();",
        "cmd.status();",
        "std::process::Command::spawn(&mut cmd);",
        "Command::output(&mut cmd);",
        "Command::status(&mut cmd);",
        "Command::/* gap */output(&mut cmd);",
    ] {
        assert!(calls.is_match(source)?, "missed {source}");
    }
    Ok(())
}

#[test]
fn spawn_scan_ignores_wrapper_calls_comments_and_literals() -> Result<()> {
    let mut calls = DirectCalls::new()?;
    for source in [
        "output_with_timeout_capped(cmd, label, timeout, cap);",
        "// cmd.spawn()",
        "/* outer /* nested */ Command::status(&mut cmd) */",
        r#"let example = "cmd.output()";"#,
        r##"let example = r#"Command::output(&mut cmd)"#;"##,
        r#"let example = b"cmd.\"output(); cmd.status()";"#,
        r#"example!("cmd.output()");"#,
    ] {
        assert!(!calls.is_match(source)?, "matched {source}");
    }
    Ok(())
}

#[test]
fn production_rivals_uses_no_direct_spawn() -> Result<()> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut pending = vec![src.join("rivals"), src.join("bin/rivals.rs")];
    let mut calls = DirectCalls::new()?;
    let mut checked = 0;
    for _ in 0..512 {
        let Some(path) = pending.pop() else {
            break;
        };
        let kind = path.symlink_metadata()?.file_type();
        assert!(
            !kind.is_symlink(),
            "unexpected source link: {}",
            path.display()
        );
        if kind.is_dir() {
            for item in fs::read_dir(path)?.take(513) {
                pending.push(item?.path());
            }
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            checked += 1;
            let direct = calls
                .is_match(&fs::read_to_string(&path)?)
                .with_context(|| format!("scan {}", path.display()))?;
            assert!(!direct, "direct spawn in {}", path.display());
        }
    }
    assert!(checked > 0);
    assert!(pending.is_empty(), "rivals source scan exceeded its bound");
    Ok(())
}
