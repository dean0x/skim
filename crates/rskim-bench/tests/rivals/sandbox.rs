use std::{
    fs::{self, OpenOptions},
    io::Write,
    os::unix::fs::PermissionsExt,
    path::Path,
};

use anyhow::Result;

use super::{Fixture, capture, json};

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

#[test]
fn production_rivals_uses_no_direct_spawn() -> Result<()> {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut pending = vec![src.join("rivals"), src.join("bin/rivals.rs")];
    let calls = regex::Regex::new(r"\.\s*(spawn|output|status)\s*\(")?;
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
            assert!(
                !calls.is_match(&fs::read_to_string(&path)?),
                "direct spawn in {}",
                path.display()
            );
        }
    }
    assert!(checked > 0);
    assert!(pending.is_empty(), "rivals source scan exceeded its bound");
    Ok(())
}
