#![cfg(all(unix, feature = "rivals"))]

use std::{
    fmt::Write,
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Result, ensure};
use rskim_bench::{
    rivals::{
        arms::Arm,
        pipeline::{Run, run_fixture},
    },
    scoreboard::test_support::FixtureRepo,
};
use rskim_research::clone::{CappedOutput, output_with_timeout_capped};
use sha2::{Digest, Sha256};

const URL: &str = "https://example.invalid/skim";
const REAL_PINS: &str = include_str!("../../scoreboard/rivals/tools.toml");
const FFF_SCRIPT: &str = r#"
[ "$#" -eq 2 ] && [ "$1" = --no-update-check ] && [ "$2" = --no-watch ] || exit 10
[ -d .git ] && [ -f a.rs ] || exit 11
case $HOME in /*/home) ;; *) exit 12 ;; esac
root=${HOME%/home}
[ "$XDG_CONFIG_HOME" = "$root/config" ] && [ "$XDG_CACHE_HOME" = "$root/cache" ] &&
    [ "$XDG_DATA_HOME" = "$root/data" ] && [ "$XDG_STATE_HOME" = "$root/state" ] || exit 12

IFS= read -r init || exit 13
[ "$init" = '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"rivals","version":"1"}}}' ] || exit 13
printf '%s\n' '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","capabilities":{"tools":{}},"serverInfo":{"name":"fixture","version":"1"}}}'
IFS= read -r ready || exit 14
[ "$ready" = '{"jsonrpc":"2.0","method":"notifications/initialized"}' ] || exit 14
IFS= read -r call || exit 15
prefix='{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"grep","arguments":{"query":"'
query=${call#"$prefix"}
query=${query%%\"*}
case $query in
    lookup_[1-9]|lookup_10|held_lookup_[1-3]) argument='"definitions_only":true' ;;
    multi_[1-3]|held_multi_[1-2]) argument='"maxResults":200' ;;
    *) exit 15 ;;
esac
expected=$(printf '%s%s","mode":"literal","context":0,%s}}}' "$prefix" "$query" "$argument")
[ "$call" = "$expected" ] || exit 15

# Watch stdin during the call. Keep a copy because a background job's stdin defaults to /dev/null.
eof="$HOME/fff-eof-$$"
trap 'rm -f "$eof"' EXIT
exec 3<&0
(
    if IFS= read -r extra <&3 || [ -n "$extra" ]; then exit 17; fi
    : > "$eof"
) &
watcher=$!
exec 3<&-
/bin/sleep 0.1
[ ! -f "$eof" ] || exit 18

# The fixture source has no JSON metacharacters in its hit lines.
body=$(awk -v query="$query" 'NR > 26 {exit 16} index($0, query "(") {printf " %d: %s\\n", NR, $0}' a.rs) || exit 16
[ -n "$body" ] || exit 16
printf '{"jsonrpc":"2.0","id":2,"result":{"content":[{"type":"text","text":"a.rs\\n%s"}]}}\n' "$body"

# Exit only after stdin closes. Extra input is an error.
wait "$watcher"
"#;

pub struct Fixture {
    dir: tempfile::TempDir,
}

impl Fixture {
    pub fn new() -> Result<Self> {
        Self::with_ignored_site(false)
    }

    pub fn with_ignored_site(ignored: bool) -> Result<Self> {
        let fixture = Self {
            dir: tempfile::tempdir()?,
        };
        let repo = FixtureRepo::new();
        let (source, golden, tasks) = documents(ignored)?;
        repo.write("a.rs", source);
        repo.write("b.rs", "fn clash() {}\nfn held_clash() {}\n");
        if ignored {
            repo.write(".gitignore", "ignored.rs\n");
            repo.write("ignored.rs", "// multi_1\n");
            repo.git(&["add", "-f", "--", "ignored.rs"]);
        }
        let sha = repo.commit_all("comparison fixture");
        let root = fixture.path("corpus/skim");
        let mut clone = fixture.git();
        clone
            .args(["clone", "--quiet", "--no-local", "--"])
            .arg(repo.root())
            .arg(&root);
        let output = capture(clone)?;
        ensure!(output.status.success(), "fixture clone failed");
        let output = capture(fixture.repo_git(["remote", "set-url", "origin", URL]))?;
        ensure!(output.status.success(), "fixture remote setup failed");
        fixture.write(
            "data/corpora.toml",
            format!("[[repos]]\nurl = '{URL}'\ncommit = '{sha}'\nlanguage = 'Rust'\n"),
        )?;
        fixture.write(
            "data/golden/skim.toml",
            format!("corpus = 'skim'\ncommit = '{sha}'\n{golden}"),
        )?;
        fixture.write(
            "data/rivals/tasks/skim.toml",
            format!("corpus = 'skim'\ncommit = '{sha}'\n{tasks}"),
        )?;
        Ok(fixture)
    }

    pub fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    pub fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> Result<()> {
        let path = self.path(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(path, bytes)?;
        Ok(())
    }

    pub fn skim(&self, version_action: &str, body: &str) -> Result<String> {
        self.script("skim", "skim 0.1.0 fixture", version_action, body)
    }

    pub fn script(
        &self,
        path: &str,
        version: &str,
        version_action: &str,
        body: &str,
    ) -> Result<String> {
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then\n{version_action}\nprintf '%s\\n' '{version}'\nexit 0\nfi\n{body}\n"
        );
        self.write(path, &script)?;
        fs::set_permissions(self.path(path), fs::Permissions::from_mode(0o700))?;
        Ok(format!("{:x}", Sha256::digest(script)))
    }

    pub fn fff(&self) -> Result<PathBuf> {
        let version = "fff-mcp 0.11.0 fixture";
        let hash = self.script("tools/fff/fff", version, "", FFF_SCRIPT)?;
        self.pin_tool("fff", &hash, version)
    }

    pub fn pin_rg(&self, hash: &str, version: &str) -> Result<PathBuf> {
        self.pin_tool("rg", hash, version)
    }

    pub fn pin_tool(&self, arm: &str, hash: &str, version: &str) -> Result<PathBuf> {
        let mut pins: toml::Value = toml::from_str(REAL_PINS)?;
        for platform in ["linux-x86_64", "macos-aarch64"] {
            pins[arm][platform]["binary_sha256"] = hash.into();
            if arm == "fff" {
                pins[arm][platform]["archive_sha256"] = hash.into();
            }
            pins[arm][platform]["version_line"] = version.into();
        }
        self.write("tools.toml", toml::to_string(&pins)?)?;
        Ok(self.path("tools.toml"))
    }

    pub fn run_pinned(&self, pin_file: &Path, arms: &[Arm]) -> Result<()> {
        run_fixture(
            &Run {
                skim_bin: &self.path("skim"),
                tools_dir: &self.path("tools"),
                corpus_dir: &self.path("corpus"),
                data_dir: &self.path("data"),
                out: &self.path("out"),
                arms,
            },
            pin_file,
        )
    }

    pub fn cli(&self, arms: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_rivals"));
        cmd.args(["run", "--arms", arms]);
        for (flag, dir) in [
            ("--skim-bin", "skim"),
            ("--tools-dir", "tools"),
            ("--corpus-dir", "corpus"),
            ("--data-dir", "data"),
            ("--out", "out"),
        ] {
            cmd.arg(flag).arg(self.path(dir));
        }
        cmd
    }

    pub fn repo_git<const N: usize>(&self, args: [&str; N]) -> Command {
        let mut cmd = self.git();
        cmd.arg("-C").arg(self.path("corpus/skim")).args(args);
        cmd
    }

    fn git(&self) -> Command {
        let mut cmd = Command::new("/usr/bin/git");
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", self.dir.path())
            .env("GIT_CONFIG_NOSYSTEM", "1");
        cmd
    }

    pub fn no_reports(&self) {
        for name in ["out/rivals.json", "out/rivals.md"] {
            assert!(!self.path(name).exists(), "unexpected {name}");
        }
    }
}

pub fn capture(mut cmd: Command) -> Result<CappedOutput> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    output_with_timeout_capped(cmd, "rivals test command", 20, 256 * 1024)
}

pub fn json(path: &Path) -> Result<serde_json::Value> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

/// Build the source, golden data and task file as one fixture.
fn documents(ignored: bool) -> Result<(String, String, String)> {
    let mut source = String::new();
    let mut golden = String::new();
    let mut tasks = String::new();
    for i in 1..=10 {
        writeln!(source, "fn lookup_{i}() {{}}")?;
        writeln!(tasks, "[[lookup]]\nfrom = 'skim-U{i:02}'")?;
        writeln!(
            golden,
            "[[lookup]]\nid = 'skim-U{i:02}'\nquery = 'lookup_{i}'\norigin = 'seed'\ndef = {{ path = 'a.rs', line = {i}, first_line = {i}, end_line = {i} }}"
        )?;
    }
    for i in 1..=3 {
        let line = 10 + i;
        writeln!(source, "fn multi_{i}() {{}}")?;
        writeln!(tasks, "[[multi]]\nfrom = 'skim-R{i:02}'")?;
        let extra_site = if i == 1 && ignored {
            ", { path = 'ignored.rs', line = 1, role = 'comment' }"
        } else {
            ""
        };
        writeln!(
            golden,
            "[[refs]]\nid = 'skim-R{i:02}'\nquery = 'multi_{i}'\norigin = 'seed'\ndef = {{ path = 'a.rs', line = {line} }}\nsites = [{{ path = 'a.rs', line = {line}, role = 'def' }}{extra_site}]"
        )?;
    }
    writeln!(source, "fn clash() {{}}\nfn caller() {{ clash(); }}")?;
    writeln!(
        golden,
        "[[clash]]\nid = 'skim-D01'\nquery = 'clash'\norigin = 'seed'\nsplit = 'none'\ndefs = [{{ path = 'a.rs', line = 14 }}, {{ path = 'b.rs', line = 1 }}]\ncalls = [{{ path = 'a.rs', line = 15, def = 'unassigned' }}]"
    )?;
    tasks.push_str("[[clash]]\nfrom = 'skim-D01'\n");
    write_new_tasks(&mut source, &mut tasks)?;
    Ok((source, golden, tasks))
}

fn write_new_tasks(source: &mut String, tasks: &mut String) -> Result<()> {
    for i in 1..=3 {
        let name = format!("held_lookup_{i}");
        let line = 15 + i;
        writeln!(source, "fn {name}() {{}}")?;
        writeln!(
            tasks,
            "[[lookup]]\nquery = '{name}'\ndef = {{ path = 'a.rs', line = {line}, first_line = {line}, end_line = {line} }}\nsites = [{{ path = 'a.rs', line = {line} }}]"
        )?;
    }
    for i in 1..=2 {
        let name = format!("held_multi_{i}");
        let def = 17 + 2 * i;
        let call = def + 1;
        writeln!(
            source,
            "fn {name}() {{}}\nfn multi_caller_{i}() {{ {name}(); }}"
        )?;
        writeln!(
            tasks,
            "[[multi]]\nquery = '{name}'\nsites = [{{ path = 'a.rs', line = {def}, role = 'def' }}, {{ path = 'a.rs', line = {call}, role = 'call' }}]"
        )?;
    }
    source.push_str("fn held_clash() {}\nfn held_caller() { held_clash(); }\n");
    tasks.push_str(
        "[[clash]]
query = 'held_clash'
split = 'exact'
defs = [{ path = 'a.rs', line = 23 }, { path = 'b.rs', line = 2 }]
calls = [{ path = 'a.rs', line = 24, def = 0 }]
sites = [{ path = 'a.rs', line = 23 }, { path = 'a.rs', line = 24 }, { path = 'b.rs', line = 2 }]
",
    );
    for name in ["absent_comment", "missing_comment"] {
        writeln!(source, "// {name}")?;
        writeln!(
            tasks,
            "[[noanswer]]\nquery = '{name}'\nkind = 'comment-or-doc'"
        )?;
    }
    for name in ["looxup_1", "looxup_2", "looxup_3"] {
        writeln!(
            tasks,
            "[[noanswer]]\nquery = '{name}'\nkind = 'one-letter-variant'"
        )?;
    }
    Ok(())
}
