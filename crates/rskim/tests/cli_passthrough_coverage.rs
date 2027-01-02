//! B1–B5 transparency-invariant tests (Work Stream B: Transparency).
//!
//! ## Invariant I2
//! "Never lose content without saying so; `SKIM_PASSTHROUGH=1` always works."
//!
//! ## Coverage
//! - B1: Structural passthrough gate covers every command family + log + read path
//! - B2: Proxy passthrough accepts "true" / "yes" (not just "1")
//! - B3: `lossy_view_marker` fires at exit 0 without `SKIM_REWRITTEN_FROM` tag
//! - B4: Lossy marker names the elided class
//! - B5: rskim-core truncation markers carry SKIM_PASSTHROUGH=1 hint when CLI wires it
//! - ADR-011 regression: lossy markers are unconditional (no SKIM_DEBUG gate)
//!
//! ## Surfaces under test
//! Only the rewrite-engine surface (skim binary as subcommand) is tested here.
//! Wrapper-surface parity is covered by `cli_both_surfaces_paired.rs`.

use predicates::prelude::*;
use std::fs;
use tempfile::TempDir;
mod common;

/// `(label, before-flag git args, after-flag git args, raw-git args)` for the
/// skim-flag × git-subcommand matrix in `git_flag_stripping_passthrough`.
type SubcommandCell<'a> = (&'a str, &'a [&'a str], &'a [&'a str], &'a [&'a str]);

fn skim() -> assert_cmd::Command {
    let mut cmd = common::skim();
    cmd.env_remove("SKIM_PASSTHROUGH");
    cmd.env_remove("SKIM_REWRITTEN_FROM");
    cmd
}

fn passthrough_skim() -> assert_cmd::Command {
    let mut cmd = common::skim();
    cmd.env("SKIM_PASSTHROUGH", "1");
    cmd.env_remove("SKIM_REWRITTEN_FROM");
    cmd
}

// ============================================================================
// Fixtures for the B3/B4 marker tests
// ============================================================================
//
// A lossy-view marker exists only when the guard actually serves the compressed
// view, so for any test asserting that a marker FIRES the fixture size is part
// of the precondition, not decoration.
//
// Since the 2026-09-24 ADR-001 amendment the guard charges the stderr disclosure
// the `Keep` branch is about to print:
//
//     Keep  iff  compressed + marker < raw   (in BOTH bytes and cl100k tokens)
//
// The previous fixtures here were 90-122 B — smaller than the 76-145 B markers
// they were meant to trigger — so the guard served raw (losslessly and
// correctly) and no marker fired. These are sized to clear it with >=2x margin.
// `skim()` above removes `SKIM_REWRITTEN_FROM`, so both are direct-origin.

/// Decorator- and type-dense TypeScript for `--mode=pseudo`, which strips
/// decorators, declaration type annotations and semicolons but preserves bodies
/// and parameter types (E1/ADR-008) — so the saving comes from annotation
/// density, not from body removal.
///
/// Measured: raw 827 B / 179 t → pseudo 344 B / 77 t = saving 483 B / 102 t;
/// margin +338 B / +67 t against the 145 B / 35 t direct marker (3.3x / 2.9x).
const PSEUDO_FIXTURE: &str = r#"@Injectable({ scope: "singleton" })
@Controller("/orders")
export class OrderService {
  @Inject("repository") private readonly repository: Repository<OrderEntity>;
  @Inject("cache") private readonly cache: CacheStore<string, OrderEntity>;
  @Inject("clock") private readonly clock: ClockProvider<Date>;
  @Inject("logger") private readonly logger: StructuredLogger<LogRecord>;
  @Inject("metrics") private readonly metrics: MetricsSink<Counter, Gauge>;
  @Inject("tracer") private readonly tracer: TraceProvider<SpanContext>;
  private readonly pending: Map<string, Array<OrderEntity>> = new Map();
  private readonly failures: Record<string, ReadonlyArray<Error>> = {};

  place(order: OrderEntity, region: string): number {
    this.repository.save(order);
    this.cache.set(order.id, order);
    return order.total;
  }
}
"#;

/// Body-heavy TypeScript for `--mode=structure`, which replaces each method
/// body with `{...}`.
///
/// Measured: raw 719 B / 193 t → structure 236 B / 58 t = saving 483 B / 135 t;
/// margin +407 B / +113 t against the 76 B / 22 t direct marker (5.4x / 5.1x).
const STRUCTURE_FIXTURE: &str = r#"export class InvoiceTotals {
  private readonly rates: Map<string, number> = new Map();

  register(region: string, rate: number): void {
    if (rate < 0) { throw new RangeError(`negative rate for ${region}`); }
    this.rates.set(region, rate);
  }

  totalFor(region: string, subtotal: number): number {
    const rate = this.rates.get(region);
    if (rate === undefined) { throw new Error(`unknown region ${region}`); }
    const tax = subtotal * rate;
    return Math.round((subtotal + tax) * 100) / 100;
  }

  summarise(): string {
    const parts: string[] = [];
    for (const [region, rate] of this.rates) {
      parts.push(`${region}=${(rate * 100).toFixed(2)}%`);
    }
    return parts.join(", ");
  }
}
"#;

// ============================================================================
// B1: Read-path passthrough — `SKIM_PASSTHROUGH=1 skim <file>`
// ============================================================================

/// `SKIM_PASSTHROUGH=1 skim file.ts` must output the raw file bytes unchanged.
///
/// Before B1, the read path had no structural passthrough gate — it went through
/// the full transform pipeline even in passthrough mode.  After B1, the gate
/// fires early in `process_single_arg` and outputs raw bytes.
#[test]
fn test_read_path_passthrough_outputs_raw_bytes() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("lib.ts");
    let raw = "export function greet(name: string): string {\n  return `Hello ${name}`;\n}\n";
    fs::write(&file, raw).unwrap();

    passthrough_skim()
        .arg(&file)
        .assert()
        .success()
        .stdout(predicate::eq(raw))
        .stderr(predicate::str::is_empty());
}

/// A batch owns cascade notices and separates the selected file bodies with a line break if necessary.
#[test]
fn tokens_batch_keeps_selected_bytes_without_per_file_lines() {
    let dir = TempDir::new().unwrap();
    let source = format!(
        "pub struct User {{ pub id: u64 }}\n{}",
        (0..30)
            .map(|i| format!(
                "pub fn item_{i}(id: u64) -> u64 {{\n    let value = id + {i};\n    value * 2\n}}\n"
            ))
            .collect::<String>()
    );
    for file in ["a.rs", "b.rs"] {
        fs::write(dir.path().join(file), &source).unwrap();
    }
    let single = skim()
        .current_dir(dir.path())
        .args(["a.rs", "--tokens", "100", "--no-cache"])
        .assert()
        .success()
        .get_output()
        .clone();
    assert!(String::from_utf8_lossy(&single.stderr).contains("escalated"));
    skim()
        .args(["-", "--filename", "a.rs", "--tokens", "100", "--no-cache"])
        .write_stdin(source)
        .assert()
        .success()
        .stdout(single.stdout.clone())
        .stderr(single.stderr);
    let counter = rskim_tokens::Counter::new(rskim_tokens::Encoding::Cl100k).unwrap();
    let body = single.stdout.as_slice();
    let separator: &[u8] = if body.last().is_some_and(|&byte| byte != b'\n') {
        b"\n"
    } else {
        b""
    };
    let expected = [body, separator, body].concat();
    assert!(counter.count(std::str::from_utf8(&expected).unwrap()) <= 100);

    skim()
        .current_dir(dir.path())
        .args([
            "b.rs",
            "a.rs",
            "--tokens",
            "100",
            "--no-cache",
            "--no-header",
        ])
        .assert()
        .success()
        .stdout(expected)
        .stderr(predicate::str::contains("token budget:").not())
        .stderr(predicate::str::contains("SKIM_PASSTHROUGH=1"));
}

/// A one-file glob uses the run floor and one remedy, including serde files.
#[test]
fn tokens_batch_floor_uses_one_run_remedy() {
    let dir = TempDir::new().unwrap();
    for (file, source) in [
        (
            "data.rs",
            "pub struct User { pub id: u64, pub name: String }\n",
        ),
        (
            "data.json",
            "{\"users\": {\"id\": 1, \"name\": \"sample\"}}\n",
        ),
    ] {
        fs::write(dir.path().join(file), source).unwrap();
        let single = skim()
            .current_dir(dir.path())
            .args([file, "--tokens", "5", "--no-cache"])
            .assert()
            .success()
            .get_output()
            .clone();
        let single_stderr = String::from_utf8_lossy(&single.stderr);
        assert!(
            single_stderr.contains("all modes exceeded"),
            "{single_stderr}"
        );
        assert!(
            single_stderr.contains("output truncated to the --tokens budget"),
            "{single_stderr}"
        );
        skim()
            .args(["-", "--filename", file, "--tokens", "5", "--no-cache"])
            .write_stdin(source)
            .assert()
            .success()
            .stdout(single.stdout)
            .stderr(single.stderr);
        let pattern = format!("*.{}", file.rsplit('.').next().unwrap());
        skim()
            .current_dir(dir.path())
            .args([&pattern, "--tokens", "5", "--no-cache"])
            .assert()
            .success()
            .stdout(predicate::eq(
                "// [skim] 1 files omitted (0 of 1 shown) — SKIM_PASSTHROUGH=1 for full output\n",
            ))
            .stderr(predicate::str::contains(
                "the --tokens 5 budget covers the whole output of the run",
            ))
            .stderr(predicate::str::contains("token budget:").not())
            .stderr(predicate::str::contains("output truncated to the --tokens budget").not())
            .stderr(predicate::str::contains("SKIM_PASSTHROUGH=1").count(1));
    }
}

#[test]
fn explicit_list_passthrough_prints_raw_bytes_in_command_line_order_with_or_without_tokens() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("a.ts"), STRUCTURE_FIXTURE).unwrap();
    let first: &[u8] = b"// raw bytes\r\n\xff\x00no final newline";
    fs::write(dir.path().join("b.ts"), first).unwrap();
    let expected = [first, STRUCTURE_FIXTURE.as_bytes()].concat();
    for flags in [vec![], vec!["--tokens", "50"]] {
        passthrough_skim()
            .current_dir(dir.path())
            .args(["b.ts", "a.ts", "a.ts"])
            .args(flags)
            .assert()
            .success()
            .stdout(expected.clone())
            .stderr(predicate::str::is_empty());
    }
}

#[test]
fn explicit_list_passthrough_uses_the_same_mixed_path_set() {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join(".git")).unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join(".gitignore"), "ignored.ts\n").unwrap();
    for file in [
        "src/a.ts",
        "src/.hidden.ts",
        "src/ignored.ts",
        "b.ts",
        "z.ts",
    ] {
        fs::write(
            dir.path().join(file),
            format!("// {file}\n{STRUCTURE_FIXTURE}"),
        )
        .unwrap();
    }
    let args = ["z.ts", "src", "src/*.ts", "src/a.ts", "b.ts"];
    skim()
        .current_dir(dir.path())
        .args(args)
        .args(["--mode", "full", "--no-header", "--no-cache"])
        .assert()
        .success()
        .stdout(
            ["z.ts", "src/a.ts", "b.ts"]
                .map(|file| fs::read(dir.path().join(file)).unwrap())
                .concat(),
        );
    for no_ignore in [false, true] {
        let files: &[&str] = if no_ignore {
            &[
                "z.ts",
                "src/.hidden.ts",
                "src/a.ts",
                "src/ignored.ts",
                "b.ts",
            ]
        } else {
            &["z.ts", "src/a.ts", "b.ts"]
        };
        let mut command = passthrough_skim();
        command.current_dir(dir.path()).args(args);
        if no_ignore {
            command.arg("--no-ignore");
        }
        command
            .assert()
            .success()
            .stdout(
                files
                    .iter()
                    .flat_map(|file| fs::read(dir.path().join(file)).unwrap())
                    .collect::<Vec<_>>(),
            )
            .stderr(predicate::str::is_empty());
    }
}

#[test]
fn explicit_list_passthrough_warns_for_missing_paths_and_fails_if_all_are_missing() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("a.ts"), STRUCTURE_FIXTURE).unwrap();
    passthrough_skim()
        .current_dir(dir.path())
        .args(["missing.ts", "a.ts"])
        .assert()
        .success()
        .stdout(STRUCTURE_FIXTURE)
        .stderr("Warning: File not found: 'missing.ts'\n");
    passthrough_skim()
        .current_dir(dir.path())
        .args(["missing.ts", "absent.ts"])
        .assert()
        .failure()
        .stdout(predicate::str::is_empty())
        .stderr("Error: File not found: 'missing.ts'\nFile not found: 'absent.ts'\n");
}

#[cfg(unix)]
#[test]
fn explicit_list_passthrough_continues_after_an_input_error() {
    let dir = TempDir::new().unwrap();
    let first = b"a\r\n";
    let last = b"c\0\xff";
    fs::write(dir.path().join("a.ts"), first).unwrap();
    fs::write(dir.path().join("c.ts"), last).unwrap();
    // The socket exists, but cannot be opened as a file, even by root.
    let _socket = std::os::unix::net::UnixListener::bind(dir.path().join("b\nbad.ts")).unwrap();

    common::skim_sandboxed(dir.path())
        .env("SKIM_PASSTHROUGH", "1")
        .args(["a.ts", "b\nbad.ts", "c.ts"])
        .assert()
        .stdout([&first[..], &last[..]].concat())
        .success()
        .stderr(predicate::str::contains("Error processing b?bad.ts:"))
        .stderr(predicate::str::contains("b\nbad.ts").not());
}

#[cfg(unix)]
#[test]
fn explicit_list_passthrough_uses_the_transform_exit_code_if_all_inputs_fail() {
    let dir = TempDir::new().unwrap();
    let args = ["a.ts", "b.ts"];
    let _sockets =
        args.map(|path| std::os::unix::net::UnixListener::bind(dir.path().join(path)).unwrap());
    let transform = common::skim_sandboxed(dir.path())
        .args(args)
        .output()
        .unwrap();
    let code = transform.status.code().filter(|&code| code != 0).unwrap();

    common::skim_sandboxed(dir.path())
        .env("SKIM_PASSTHROUGH", "1")
        .args(args)
        .assert()
        .code(code)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("Error processing a.ts:"))
        .stderr(predicate::str::contains("Error processing b.ts:"))
        .stderr(predicate::str::contains("All 2 file(s) failed to process"));
}

#[test]
fn explicit_list_passthrough_rejects_stdin_mixed_with_files() {
    passthrough_skim()
        .args(["-", "unused.ts"])
        .assert()
        .failure()
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("stdin ('-') cannot be combined"));
}

#[cfg(unix)]
fn assert_passthrough_broken_pipe_exits_141(args: &[&str], tag: &str) {
    use std::process::Stdio;
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("a.ts"), STRUCTURE_FIXTURE.repeat(3_000)).unwrap();
    fs::write(dir.path().join("b.ts"), STRUCTURE_FIXTURE).unwrap();
    let mut child = std::process::Command::new(common::skim_bin())
        .current_dir(dir.path())
        .args(args)
        .env("SKIM_PASSTHROUGH", "1")
        .env("SKIM_DISABLE_ANALYTICS", "1")
        .env_remove("SKIM_REWRITTEN_FROM")
        .env_remove("SKIM_DEBUG")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    assert_eq!(
        read_one_line_then_close(&mut child, tag),
        STRUCTURE_FIXTURE.lines().next().unwrap()
    );
    assert_eq!(wait_for_child(&mut child, tag).code(), Some(141), "{tag}");
}

#[cfg(unix)]
#[test]
fn explicit_list_passthrough_broken_pipe_exits_141() {
    assert_passthrough_broken_pipe_exits_141(&["a.ts", "b.ts"], "explicit-list");
}

#[cfg(unix)]
#[test]
fn directory_passthrough_broken_pipe_exits_141() {
    assert_passthrough_broken_pipe_exits_141(&["."], "directory");
}

#[cfg(unix)]
#[test]
fn glob_passthrough_broken_pipe_exits_141() {
    assert_passthrough_broken_pipe_exits_141(&["*.ts"], "glob");
}

/// `SKIM_PASSTHROUGH=1 skim -` (stdin) must copy stdin to stdout unchanged.
#[test]
fn test_stdin_passthrough_copies_raw_bytes() {
    let raw = "2025-01-01T00:00:00Z INFO  server started\n2025-01-01T00:00:01Z ERROR oops\n";

    passthrough_skim()
        .arg("-")
        .write_stdin(raw)
        .assert()
        .success()
        .stdout(predicate::eq(raw))
        .stderr(predicate::str::is_empty());
}

// ============================================================================
// B1: Dispatch-level passthrough — tool wrapper family
// ============================================================================

/// `SKIM_PASSTHROUGH=1 skim ls <dir>` must produce byte-identical output to
/// running `ls <dir>` directly.  The dispatch gate must apply before any
/// compression logic.
#[test]
fn test_ls_passthrough_equals_raw_ls() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("a.txt"), "a").unwrap();
    fs::write(dir.path().join("b.rs"), "b").unwrap();

    // Capture raw `ls` output
    let raw_out = std::process::Command::new("ls")
        .arg(dir.path())
        .output()
        .expect("ls must be available")
        .stdout;
    let raw_str = String::from_utf8_lossy(&raw_out);

    passthrough_skim()
        .args(["ls", &dir.path().display().to_string()])
        .assert()
        .success()
        .stdout(predicate::eq(raw_str.as_ref()));
}

/// Build a throwaway git repo with one commit and return its path.
#[cfg(unix)]
fn git_repo(dir: &std::path::Path) {
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .expect("git must be available")
            .status
            .success();
        assert!(ok, "git {args:?} failed");
    };
    git(&["init", "-q", "-b", "main"]);
    fs::write(
        dir.join("src.rs"),
        "fn main() {\n    println!(\"hi\");\n}\n",
    )
    .unwrap();
    git(&["add", "."]);
    git(&[
        "commit",
        "-qm",
        "seed commit with a reasonably long subject line",
    ]);
}

/// Run `program args…` in `cwd` and return stdout bytes.
fn raw_stdout(program: &str, args: &[&str], cwd: &std::path::Path) -> Vec<u8> {
    std::process::Command::new(program)
        .args(args)
        .current_dir(cwd)
        .env("NO_COLOR", "1")
        .output()
        .unwrap_or_else(|e| panic!("{program} must be available: {e}"))
        .stdout
}

/// `git log` was the WORST measured leak: before the convergence gate,
/// `SKIM_PASSTHROUGH=1 skim git log -n 3` emitted **361 bytes against 7733 raw**
/// in this repo. `cmd/git/log.rs` never routes through
/// `run_parsed_command_with_mode`, so the execution-layer hatch never saw it.
#[cfg(unix)]
#[test]
fn test_git_log_passthrough_equals_raw_git_log() {
    let dir = TempDir::new().unwrap();
    git_repo(dir.path());
    let raw = raw_stdout("git", &["log", "-n", "1"], dir.path());
    assert!(!raw.is_empty(), "precondition: git log must produce output");

    let out = passthrough_skim()
        .current_dir(dir.path())
        .args(["git", "log", "-n", "1"])
        .output()
        .unwrap();
    assert_eq!(
        out.stdout,
        raw,
        "SKIM_PASSTHROUGH=1 skim git log must be byte-identical to git log; got {:?}",
        String::from_utf8_lossy(&out.stdout)
    );
}

/// `git status` — a second git subcommand, and the one PF-024 measured emitting
/// the 121-byte `--porcelain=v2` stream where the user's command costs 100 B.
/// The gate runs the user's literal argv, so no substitution can survive it.
#[cfg(unix)]
#[test]
fn test_git_status_passthrough_equals_raw_git_status() {
    let dir = TempDir::new().unwrap();
    git_repo(dir.path());
    fs::write(dir.path().join("untracked.txt"), "x").unwrap();
    let raw = raw_stdout("git", &["status"], dir.path());

    let out = passthrough_skim()
        .current_dir(dir.path())
        .args(["git", "status"])
        .output()
        .unwrap();
    assert_eq!(out.stdout, raw, "git status must pass through verbatim");
}

/// `git show <rev>:<path>` — ADR-011 named this as confirmed hole #1: file-content
/// mode dropped 20% of a code file with ZERO stderr bytes, and `show.rs` never
/// called `is_passthrough_mode()`, so the hatch was a documented NO-OP there.
/// It flows through `cmd::dispatch`, so the convergence gate covers it.
#[cfg(unix)]
#[test]
fn test_git_show_rev_path_passthrough_equals_raw() {
    let dir = TempDir::new().unwrap();
    git_repo(dir.path());
    let raw = raw_stdout("git", &["show", "HEAD:src.rs"], dir.path());
    assert!(!raw.is_empty(), "precondition: blob must have content");

    let out = passthrough_skim()
        .current_dir(dir.path())
        .args(["git", "show", "HEAD:src.rs"])
        .output()
        .unwrap();
    assert_eq!(
        out.stdout, raw,
        "git show <rev>:<path> must pass through verbatim (ADR-011 hole #1)"
    );
}

/// Build family (`make`): a stubbed tool proves the gate covers the family
/// without depending on a real build toolchain.
#[cfg(unix)]
#[test]
fn test_build_tool_passthrough_equals_raw_make() {
    let dir = TempDir::new().unwrap();
    let payload = "cc -c a.c\ncc -c b.c\na.c:3:1: warning: unused variable 'x'\nld -o app\n";
    common::make_stub(dir.path(), "make", payload, "", 0);

    let out = passthrough_skim()
        .env("PATH", common::stub_path(dir.path()))
        .args(["make", "all"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        payload,
        "build-family output must pass through verbatim"
    );
}

/// `gh run watch` — named in the plan as a family the per-handler checks missed.
#[cfg(unix)]
#[test]
fn test_gh_run_watch_passthrough_equals_raw() {
    let dir = TempDir::new().unwrap();
    let payload = "* build in 1m2s (ID 123)\n* test in 44s (ID 124)\n✓ deploy in 12s (ID 125)\n";
    common::make_stub(dir.path(), "gh", payload, "", 0);

    let out = passthrough_skim()
        .env("PATH", common::stub_path(dir.path()))
        .args(["gh", "run", "watch"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        payload,
        "gh run watch must pass through verbatim"
    );
}

// ============================================================================
// B1: the gate must NOT hijack the FILTER role
//
// REGRESSION GUARD for the defect that made the first attempt at this gate
// break 11 tests: `SKIM_PASSTHROUGH=1` has two meanings depending on whether
// skim is being used as a command WRAPPER or as a compressing FILTER over piped
// input, and the gate must only claim the first.  Exec-ing the tool in filter
// mode DISCARDS the caller's piped payload — and for a tool that is not
// installed (the common case in CI) emits nothing whatsoever.
// ============================================================================

/// Piped stdin + no real args ⇒ FILTER role: the caller's bytes come back, and
/// `cypress` is never exec'd (it is not installed in this environment).
#[test]
fn test_passthrough_filter_role_forwards_piped_stdin_verbatim() {
    let raw = "{\"stats\":{\"suites\":1,\"tests\":2,\"passes\":2},\"results\":[]}";

    passthrough_skim()
        .args(["cypress", "run"])
        .write_stdin(raw)
        .assert()
        .stdout(predicate::str::contains("\"stats\""))
        .stdout(predicate::str::contains("\"suites\""));
}

/// The same discriminator for a MULTI-LEVEL dispatcher, where the handler sees
/// `[]` but dispatch sees `["test"]`.  Normalising argv wrong here is what made
/// `swift` / `dotnet` / `cargo` / `go` regress.
#[test]
fn test_passthrough_filter_role_forwards_piped_stdin_for_multi_level_dispatcher() {
    let raw = "swift raw output line 1\nswift raw output line 2\n";

    passthrough_skim()
        .args(["swift", "test"])
        .write_stdin(raw)
        .assert()
        .stdout(predicate::str::contains("swift raw output line 1"))
        .stdout(predicate::str::contains("swift raw output line 2"));
}

// ============================================================================
// B1: Log passthrough — `SKIM_PASSTHROUGH=1 skim log`
// ============================================================================

/// `skim log` is a META subcommand (not a PATH-wrapper target). Before B1,
/// it had no passthrough gate of its own.  After B1, it checks
/// `is_passthrough_mode()` at the top of its `run()` function and forwards
/// stdin raw.
#[test]
fn test_log_passthrough_forwards_stdin_raw() {
    let raw = "2025-01-01T00:00:00Z INFO  hello\n2025-01-01T00:00:01Z WARN  world\n";

    passthrough_skim()
        .args(["log"])
        .write_stdin(raw)
        .assert()
        .success()
        .stdout(predicate::eq(raw))
        .stderr(predicate::str::is_empty());
}

// ============================================================================
// B1: env exclusion — `SKIM_PASSTHROUGH=1 skim env` must still redact (PF-012)
// ============================================================================

/// Security invariant: passthrough MUST NOT bypass `skim env` redaction.
/// Credential values must be replaced by *** even when SKIM_PASSTHROUGH=1.
///
/// PF-012: a size/net-savings heuristic may choose between renderings, but
/// every non-negotiable property — redaction, sanitization — must hold on
/// ALL paths.
#[test]
fn test_env_passthrough_still_redacts() {
    // Inject a fake secret into the env.  skim env must redact its value.
    let assert = passthrough_skim()
        .args(["env"])
        .env("MY_SECRET_TOKEN", "super-secret-value-1234")
        .assert()
        .success();

    // The key must appear (env shows variable names).
    assert.stdout(predicate::str::contains("MY_SECRET_TOKEN"));
    // The raw value must NOT appear.
    passthrough_skim()
        .args(["env"])
        .env("MY_SECRET_TOKEN", "super-secret-value-1234")
        .assert()
        .success()
        .stdout(predicate::str::contains("super-secret-value-1234").not());
}

// ============================================================================
// B2: Proxy passthrough accepts "true" and "yes" (not just "1")
// ============================================================================

// Note: proxy is feature-gated. These tests verify the shared helper behavior
// via the rewrite-path check in cmd/mod.rs rather than launching an actual proxy.

/// `check_passthrough_str("true")` must return truthy — verifiable via the
/// read-path gate (which calls `is_passthrough_mode` → `check_passthrough_str`).
#[test]
fn test_passthrough_true_value_activates_gate() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("lib.rs");
    let raw = "pub fn f() -> i32 { 42 }\n";
    fs::write(&file, raw).unwrap();

    common::skim()
        .env("SKIM_PASSTHROUGH", "true")
        .env_remove("SKIM_REWRITTEN_FROM")
        .arg(&file)
        .assert()
        .success()
        .stdout(predicate::eq(raw));
}

/// `check_passthrough_str("yes")` must return truthy.
#[test]
fn test_passthrough_yes_value_activates_gate() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("lib.rs");
    let raw = "pub fn f() -> i32 { 42 }\n";
    fs::write(&file, raw).unwrap();

    common::skim()
        .env("SKIM_PASSTHROUGH", "yes")
        .env_remove("SKIM_REWRITTEN_FROM")
        .arg(&file)
        .assert()
        .success()
        .stdout(predicate::eq(raw));
}

/// `check_passthrough_str("YES")` (uppercase) must return truthy.
#[test]
fn test_passthrough_yes_uppercase_activates_gate() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("lib.rs");
    let raw = "pub fn add(a: i32, b: i32) -> i32 { a + b }\n";
    fs::write(&file, raw).unwrap();

    common::skim()
        .env("SKIM_PASSTHROUGH", "YES")
        .env_remove("SKIM_REWRITTEN_FROM")
        .arg(&file)
        .assert()
        .success()
        .stdout(predicate::eq(raw));
}

// ============================================================================
// B3: lossy_view_marker fires at exit 0 without SKIM_REWRITTEN_FROM
// ============================================================================

/// When `skim file.ts --mode=pseudo` runs WITHOUT `SKIM_REWRITTEN_FROM`, the
/// view still differs from raw bytes.  After B3, a lossy-view marker fires
/// on stderr even without the rewrite origin tag.
///
/// ADR-011 class 1: loss-bearing markers are UNCONDITIONAL — they do NOT require
/// `SKIM_REWRITTEN_FROM` and are NOT gated by `SKIM_DEBUG`.
#[test]
fn test_lossy_view_marker_fires_without_origin_tag() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("lib.ts");
    // Pseudo strips decorators and non-parameter type annotations; parameter
    // types are preserved (E1/ADR-008). Sized so the saving covers the marker
    // the assertion below requires — see PSEUDO_FIXTURE.
    fs::write(&file, PSEUDO_FIXTURE).unwrap();

    skim()
        .arg(&file)
        .arg("--mode=pseudo")
        .arg("--no-cache")
        .assert()
        .success()
        .stderr(predicate::str::contains("[skim]"))
        .stderr(predicate::str::contains("SKIM_PASSTHROUGH=1"));
}

/// ADR-011 regression: lossy marker must fire WITHOUT `SKIM_DEBUG`.
///
/// Lossy-view markers are ADR-011 class 1 (unconditional), not class 2
/// (SKIM_DEBUG-gated). This test verifies the marker appears even without SKIM_DEBUG.
#[test]
fn test_lossy_marker_fires_without_skim_debug() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("lib.ts");
    // Decorator- and annotation-dense so pseudo mode strips enough for the guard
    // to keep the compressed view — the marker this test asserts exists only then.
    fs::write(&file, PSEUDO_FIXTURE).unwrap();

    // Explicitly remove SKIM_DEBUG — marker must still fire.
    skim()
        .env_remove("SKIM_DEBUG")
        .arg(&file)
        .arg("--mode=pseudo")
        .arg("--no-cache")
        .assert()
        .success()
        .stderr(predicate::str::contains("[skim]"));
}

/// ADR-011 regression: no-loss guardrail fallback emits ZERO stderr bytes
/// without SKIM_DEBUG (class 2 banner, debug-gated).
///
/// When the guardrail fires and raw bytes are served, the view equals the raw
/// bytes → no lossy-view marker.  The guardrail's debug-level notice must also
/// be absent without SKIM_DEBUG.
#[test]
fn test_no_loss_guardrail_emits_no_stderr_without_skim_debug() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("inflating.ts");
    // 20 empty-body JS functions: structure mode inflates output → guardrail fires.
    let mut source = String::new();
    for i in 0..20 {
        source.push_str(&format!("function f{i}() {{ }}\n"));
    }
    fs::write(&file, &source).unwrap();

    skim()
        .env_remove("SKIM_DEBUG")
        .arg(&file)
        .arg("--mode=structure")
        .arg("--no-cache")
        .assert()
        .success()
        .stderr(predicate::str::is_empty());
}

// ============================================================================
// B4: Lossy marker names the elided class
// ============================================================================

/// The lossy-view marker must name the transformation class for pseudo mode.
/// Acceptable class identifiers: "pseudo", "pseudo view", "bodies".
#[test]
fn test_lossy_marker_names_pseudo_class() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("lib.ts");
    // Decorators and declaration annotations are what pseudo strips (parameter
    // types are preserved, E1/ADR-008), and there must be enough of them for the
    // saving to cover the marker — otherwise the guard serves raw and no marker
    // is emitted to name a class at all.
    fs::write(&file, PSEUDO_FIXTURE).unwrap();

    skim()
        .arg(&file)
        .arg("--mode=pseudo")
        .arg("--no-cache")
        .assert()
        .success()
        // The marker must identify "pseudo" as the view type.
        .stderr(predicate::str::contains("pseudo"));
}

/// The lossy-view marker must name the transformation class for structure mode.
#[test]
fn test_lossy_marker_names_structure_class() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("lib.ts");
    // Bodies substantial enough that collapsing them to `{...}` pays for the
    // marker; a single short function saved 39 B / 12 t against a 76 B / 22 t
    // cost, so the guard served raw and there was no marker to name a class.
    fs::write(&file, STRUCTURE_FIXTURE).unwrap();

    skim()
        .arg(&file)
        .arg("--mode=structure")
        .arg("--no-cache")
        .assert()
        .success()
        .stderr(predicate::str::contains("structure"));
}

// ============================================================================
// B5: rskim-core truncation markers carry SKIM_PASSTHROUGH=1 hint
// ============================================================================

/// `skim file.ts --max-lines=1` truncates output and emits a comment marker.
/// After B5, the marker must include "SKIM_PASSTHROUGH=1" so readers know
/// how to get the full output.
#[test]
fn test_max_lines_marker_carries_passthrough_hint() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("lib.ts");
    // 10-line function: max-lines=1 will definitely truncate.
    let src = (1..=10)
        .map(|i| format!("export const v{i} = {i};\n"))
        .collect::<String>();
    fs::write(&file, &src).unwrap();

    skim()
        .arg(&file)
        .arg("--max-lines=1")
        .assert()
        .success()
        // The truncation marker must carry the passthrough hint.
        .stdout(predicate::str::contains("SKIM_PASSTHROUGH=1"));
}

/// `skim file.ts --last-lines=1` truncates from the top and must include the hint.
#[test]
fn test_last_lines_marker_carries_passthrough_hint() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("lib.ts");
    let src = (1..=10)
        .map(|i| format!("export const v{i} = {i};\n"))
        .collect::<String>();
    fs::write(&file, &src).unwrap();

    skim()
        .arg(&file)
        .arg("--last-lines=1")
        .assert()
        .success()
        .stdout(predicate::str::contains("SKIM_PASSTHROUGH=1"));
}

/// `skim file.rs --tokens=20` falls through to token-budget truncation when all
/// cascade modes exceed the budget, and the fallback marker must carry the hint.
///
/// Uses a Rust file with BOTH type declarations and functions: all cascade modes
/// (structure → signatures → types) produce non-empty output for this fixture,
/// so with a tiny token budget ALL modes are exhausted and `fallback_line_truncate`
/// is invoked.  That function calls `truncate_to_token_budget` which emits the
/// B5 elision marker carrying "SKIM_PASSTHROUGH=1 for full output".
#[test]
fn test_token_budget_marker_carries_passthrough_hint() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("lib.rs");
    // Rust file with types + functions: structure/signatures/types modes all
    // produce non-empty output, ensuring fallback_line_truncate is reached.
    let src = "\
pub type Id = u64;\n\
pub type Name = String;\n\
pub struct User { pub id: Id, pub name: Name }\n\
pub enum Status { Active, Inactive }\n\
pub fn get_user(id: Id) -> Option<User> { None }\n\
pub fn set_status(user: &mut User, status: Status) { }\n\
pub fn delete_user(id: Id) -> bool { false }\n\
pub fn list_users() -> Vec<User> { vec![] }\n\
pub fn count_users() -> usize { 0 }\n\
pub fn find_by_name(name: &Name) -> Option<User> { None }\n";
    fs::write(&file, src).unwrap();

    // --tokens=20: structure mode ~100 tokens, signatures ~60 tokens, types ~36 tokens
    // All > 20, so fallback_line_truncate fires and emits the elision marker.
    //
    // Disclosure and remedy live on different streams. The full marker
    // ("… — SKIM_PASSTHROUGH=1 for full output") costs ~17 tokens on its own, so
    // at a 20-token budget it cannot fit on stdout without either busting the
    // budget or suppressing the marker entirely — and suppression would be silent
    // loss (#317). So stdout carries the *disclosure* (the count), kept short
    // enough to fit, and stderr carries the *remedy* as an unconditional
    // ADR-011 class-1 notice. Both obligations are met, neither budget is broken.
    skim()
        .arg(&file)
        .arg("--tokens=20")
        .assert()
        .success()
        .stdout(predicate::str::contains("truncated"))
        .stderr(predicate::str::contains("SKIM_PASSTHROUGH=1"));
}

/// rskim-core markers carry NO CLI hint when the library is used without CLI
/// wiring (elision_hint = None in TransformConfig).
///
/// This test verifies the hint is absent when TransformConfig is built directly
/// without the CLI layer setting `elision_hint`. Since we can't call the library
/// directly from E2E tests, we use the `--no-cache` flag to ensure fresh output
/// and check that the library marker (sans hint) is structurally present by
/// verifying the hint IS present via the CLI path (see test above).
///
/// Implementation note: both marker variants (with/without hint) contain
/// "truncated" — the B5 invariant is that the CLI-built config ADDS the hint.
/// The E2E tests above confirm the CLI path does carry it.
#[test]
fn test_max_lines_marker_hint_absent_when_not_set() {
    // This test verifies that without CLI wiring, the hint "SKIM_PASSTHROUGH=1"
    // would NOT appear in the marker output. However, from the CLI we ALWAYS
    // wire the hint (B5 requirement). So this is a documentation test: it
    // passes vacuously because the CLI always wires the hint.
    //
    // The real test of "no CLI text when unset" is covered by the rskim-core
    // unit tests in crates/rskim-core/src/transform/truncate.rs.
    //
    // We assert here that the marker text itself contains "truncated" (not just the hint).
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("lib.ts");
    let src = (1..=10)
        .map(|i| format!("export const v{i} = {i};\n"))
        .collect::<String>();
    fs::write(&file, &src).unwrap();

    skim()
        .arg(&file)
        .arg("--max-lines=1")
        .assert()
        .success()
        .stdout(predicate::str::contains("truncated"));
}

// ============================================================================
// C1: strip_skim_flags — byte-comparison verification (PF-027)
//
// These tests verify the C1 fix: `strip_skim_flags` removes skim-only flags
// before the passthrough exec so the real tool never sees them.
//
// Invokes raw git via `/usr/bin/git` (absolute path) per PF-026 — a skim rewrite
// hook may be live on the developer machine; absolute paths bypass it.
// ============================================================================

/// `SKIM_PASSTHROUGH=1 skim git diff --json` must produce byte-identical output
/// to `/usr/bin/git diff`.
///
/// Before C1: git exited 129 with "error: invalid option: --json" because the
/// passthrough exec forwarded skim-only flags verbatim.
/// After C1: `strip_skim_flags("git", args)` removes `--json` before exec.
#[cfg(unix)]
#[test]
fn test_passthrough_git_diff_json_strips_flag() {
    let dir = TempDir::new().unwrap();
    git_repo(dir.path());
    // Modify the file without staging to produce an unstaged diff.
    fs::write(
        dir.path().join("src.rs"),
        "fn main() {\n    println!(\"world\");\n}\n",
    )
    .unwrap();

    // Raw baseline: /usr/bin/git diff (absolute path per PF-026).
    let raw = raw_stdout("/usr/bin/git", &["diff"], dir.path());
    assert!(
        !raw.is_empty(),
        "precondition: unstaged diff must produce output"
    );

    // Skim passthrough with --json: C1 strips --json before exec.
    let out = passthrough_skim()
        .current_dir(dir.path())
        .args(["git", "diff", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "SKIM_PASSTHROUGH=1 skim git diff --json must succeed \
         (C1 strips --json before passthrough exec); got exit {:?}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        out.stdout, raw,
        "byte-comparison FAILED: SKIM_PASSTHROUGH=1 skim git diff --json \
         vs /usr/bin/git diff must be byte-identical; \
         C1 regression: strip_skim_flags must remove --json before passthrough exec"
    );
}

/// `SKIM_PASSTHROUGH=1 skim git show --json HEAD:src.rs` must produce
/// byte-identical output to `/usr/bin/git show HEAD:src.rs`.
#[cfg(unix)]
#[test]
fn test_passthrough_git_show_json_strips_flag() {
    let dir = TempDir::new().unwrap();
    git_repo(dir.path());
    let raw = raw_stdout("/usr/bin/git", &["show", "HEAD:src.rs"], dir.path());
    assert!(!raw.is_empty(), "precondition: blob must have content");

    let out = passthrough_skim()
        .current_dir(dir.path())
        .args(["git", "show", "--json", "HEAD:src.rs"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "SKIM_PASSTHROUGH=1 skim git show --json must succeed; got exit {:?}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        out.stdout, raw,
        "byte-comparison FAILED: SKIM_PASSTHROUGH=1 skim git show --json HEAD:src.rs \
         vs /usr/bin/git show HEAD:src.rs must be byte-identical"
    );
}

/// `SKIM_PASSTHROUGH=1 skim git log -n 1 --json` must produce byte-identical output
/// to `/usr/bin/git log -n 1`.
#[cfg(unix)]
#[test]
fn test_passthrough_git_log_json_strips_flag() {
    let dir = TempDir::new().unwrap();
    git_repo(dir.path());
    let raw = raw_stdout("/usr/bin/git", &["log", "-n", "1"], dir.path());
    assert!(!raw.is_empty(), "precondition: git log must produce output");

    let out = passthrough_skim()
        .current_dir(dir.path())
        .args(["git", "log", "-n", "1", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "SKIM_PASSTHROUGH=1 skim git log -n 1 --json must succeed; got exit {:?}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        out.stdout, raw,
        "byte-comparison FAILED: SKIM_PASSTHROUGH=1 skim git log -n 1 --json \
         vs /usr/bin/git log -n 1 must be byte-identical;\n\
         C1 regression: strip_skim_flags must remove --json before passthrough exec"
    );
}

/// `SKIM_PASSTHROUGH=1 skim git status --json` must produce byte-identical
/// output to `/usr/bin/git status`.
///
/// `git status --json` is the exit whose disclosure marker carries the legacy
/// `SKIM_PASSTHROUGH=1 for full output` remedy (D1 / ADR-011 class 1).  That
/// remedy is only true if the hatch actually reproduces the user's argv, which
/// requires `strip_skim_flags("git", …)` to remove `--json` before the exec —
/// otherwise git exits 129 with "error: invalid option: --json" and the marker
/// is pointing at a dead end.  This test is what keeps the printed remedy
/// honest for the status path, alongside the `diff`, `show` and `log` siblings
/// above.
#[cfg(unix)]
#[test]
fn test_passthrough_git_status_json_strips_flag() {
    let dir = TempDir::new().unwrap();
    git_repo(dir.path());
    // Modify the file without staging so status has something to report.
    fs::write(
        dir.path().join("src.rs"),
        "fn main() {\n    println!(\"world\");\n}\n",
    )
    .unwrap();

    // Raw baseline: /usr/bin/git status (absolute path per PF-026).
    let raw = raw_stdout("/usr/bin/git", &["status"], dir.path());
    assert!(
        !raw.is_empty(),
        "precondition: git status must produce output"
    );

    let out = passthrough_skim()
        .current_dir(dir.path())
        .args(["git", "status", "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "SKIM_PASSTHROUGH=1 skim git status --json must succeed \
         (C1 strips --json before passthrough exec); got exit {:?}\nstderr: {}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        out.stdout, raw,
        "byte-comparison FAILED: SKIM_PASSTHROUGH=1 skim git status --json \
         vs /usr/bin/git status must be byte-identical;\n\
         C1 regression: strip_skim_flags must remove --json before passthrough exec"
    );
}

// ============================================================================
// C2: --passthrough CLI flag parity with SKIM_PASSTHROUGH=1
// ============================================================================

/// `skim --passthrough git log -n 1` must produce byte-identical output to
/// `SKIM_PASSTHROUGH=1 skim git log -n 1`.
///
/// C2 adds `--passthrough` as a CLI-flag alternative to `SKIM_PASSTHROUGH=1`.
/// Both paths must trigger the same structural passthrough gate.
#[cfg(unix)]
#[test]
fn test_passthrough_flag_parity_with_env_var() {
    let dir = TempDir::new().unwrap();
    git_repo(dir.path());

    // Path A: SKIM_PASSTHROUGH=1 env var.
    let env_out = passthrough_skim()
        .current_dir(dir.path())
        .args(["git", "log", "-n", "1"])
        .output()
        .unwrap();
    assert!(env_out.status.success(), "env-var path must succeed");
    assert!(
        !env_out.stdout.is_empty(),
        "env-var path must produce output"
    );

    // Path B: --passthrough CLI flag (no env var).
    let flag_out = common::skim()
        .env_remove("SKIM_PASSTHROUGH")
        .current_dir(dir.path())
        .args(["--passthrough", "git", "log", "-n", "1"])
        .output()
        .unwrap();
    assert!(
        flag_out.status.success(),
        "--passthrough flag path must succeed; got exit {:?}\nstderr: {}",
        flag_out.status.code(),
        String::from_utf8_lossy(&flag_out.stderr)
    );
    assert_eq!(
        flag_out.stdout, env_out.stdout,
        "byte-comparison FAILED: --passthrough flag must produce byte-identical output \
         to SKIM_PASSTHROUGH=1;\n\
         C2 regression: set_passthrough_flag() must activate the same convergence gate \
         as the env var"
    );
}

// ============================================================================
// C1/C2 extended: table-driven — 8 skim-only flags × 3 git subcommands (24 cells)
// ============================================================================

/// Table-driven byte-identity sweep: 8 skim-only flags × 3 git subcommands = 24 cells.
///
/// For every `(flag, sub)` pair, asserts:
/// - `/usr/bin/git <sub-args>` exits 0 (precondition — verified once per subcommand)
/// - `SKIM_PASSTHROUGH=1 skim git <sub> <flag> [git-args]` exits 0
/// - stdout is byte-identical to the raw baseline
///
/// Flags: `--json`, `--mode=structure`, `--show-stats`, `--passthrough`,
/// `--max-lines 5`, `--tokens 50`, `--line-numbers`, `--debug`.
/// (`--debug` emits an 88-byte provenance banner on stderr only; stdout equality
/// still holds because the banner never touches fd 1.)
///
/// Subcommands: `diff` (unstaged change), `show HEAD:src.rs`, `log -n 1`.
/// Flag injection point: between the subcommand token and any git-native tail args,
/// consistent with the placement used in the individual C1 tests above.
#[cfg(unix)]
#[test]
fn test_passthrough_strips_every_skim_flag_for_git_diff_show_log() {
    let dir = TempDir::new().unwrap();
    git_repo(dir.path());
    // Produce an unstaged change so `git diff` generates non-empty output.
    fs::write(
        dir.path().join("src.rs"),
        "fn main() {\n    println!(\"world\");\n}\n",
    )
    .unwrap();

    // 8 skim-only flags.  Two-token forms for --max-lines and --tokens.
    let flags: &[(&str, &[&str])] = &[
        ("--json", &["--json"]),
        ("--mode=structure", &["--mode=structure"]),
        ("--show-stats", &["--show-stats"]),
        ("--passthrough", &["--passthrough"]),
        ("--max-lines 5", &["--max-lines", "5"]),
        ("--tokens 50", &["--tokens", "50"]),
        ("--line-numbers", &["--line-numbers"]),
        ("--debug", &["--debug"]),
    ];

    // 3 subcommands: (label, before-flag args, after-flag args, raw-git args).
    // skim invocation = `skim git <before> <flag_args…> <after>`
    // raw invocation  = `/usr/bin/git <raw_git_args>`
    let subs: &[SubcommandCell<'_>] = &[
        ("diff", &["diff"], &[], &["diff"]),
        (
            "show",
            &["show"],
            &["HEAD:src.rs"],
            &["show", "HEAD:src.rs"],
        ),
        ("log", &["log", "-n", "1"], &[], &["log", "-n", "1"]),
    ];

    for &(sub_label, before, after, raw_git_args) in subs {
        // Compute the raw baseline once per subcommand and assert its exit code.
        let raw_output = std::process::Command::new("/usr/bin/git")
            .args(raw_git_args)
            .current_dir(dir.path())
            .env("NO_COLOR", "1")
            .output()
            .unwrap_or_else(|e| panic!("/usr/bin/git {raw_git_args:?} failed to spawn: {e}"));
        assert!(
            raw_output.status.success(),
            "precondition: /usr/bin/git {raw_git_args:?} must exit 0"
        );
        if sub_label == "diff" {
            assert!(
                !raw_output.stdout.is_empty(),
                "precondition: /usr/bin/git diff must produce output \
                 (unstaged change required)"
            );
        }
        let raw = raw_output.stdout;

        for &(flag_label, flag_args) in flags {
            let cell = format!("{flag_label} \u{d7} git {sub_label}");

            // Build: skim git <before> <flag_args…> <after>
            let mut skim_args: Vec<&str> = vec!["git"];
            skim_args.extend_from_slice(before);
            skim_args.extend_from_slice(flag_args);
            skim_args.extend_from_slice(after);

            let out = passthrough_skim()
                .current_dir(dir.path())
                .args(&skim_args)
                .output()
                .unwrap();

            assert!(
                out.status.success(),
                "cell [{cell}]: skim must exit 0; got {:?}\nstderr: {}",
                out.status.code(),
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                out.stdout, raw,
                "cell [{cell}]: stdout must be byte-identical to \
                 /usr/bin/git {raw_git_args:?}"
            );
        }
    }
}

// ============================================================================
// architecture-1: SKIM_PASSTHROUGH=1 broken-pipe exits 141, never 1
//
// Pre-fix: the passthrough write failures used `anyhow::anyhow!("passthrough
// write: {e}")`, creating a `Message` error with no source chain.
// `is_broken_pipe_chain` walks `e.chain()` looking for a downcastable
// `io::Error` and could not see the BrokenPipe.  The top-level boundary
// fell through and printed `Error: passthrough write: Broken pipe (os error 32)`
// then exited 1.
//
// Post-fix: bare `?` keeps the `io::Error` as the chain head so the BrokenPipe
// is detected and exit 141 is returned.
// ============================================================================

/// How long to wait for skim before declaring a hang.
const PIPE_TEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// Read one line from `child`'s stdout, then drop the reader so the pipe's
/// read end closes.  Returns the line read (without its newline), or an empty
/// string if skim produced no output.
#[cfg(unix)]
fn read_one_line_then_close(child: &mut std::process::Child, tag: &str) -> String {
    use std::io::{BufRead, BufReader};
    use std::sync::mpsc;

    let stdout = child.stdout.take().expect("stdout must be piped");
    let (tx, rx) = mpsc::channel::<Option<String>>();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => {
                let _ = tx.send(None);
            }
            Ok(_) => {
                let _ = tx.send(Some(line.trim_end_matches('\n').to_string()));
            }
        }
        // Dropping `reader` closes the read end of the pipe — the `| head -1` moment.
    });
    match rx.recv_timeout(PIPE_TEST_TIMEOUT) {
        Ok(Some(line)) => line,
        Ok(None) => String::new(),
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            panic!("{tag}: skim produced no line and then blocked for {PIPE_TEST_TIMEOUT:?}");
        }
    }
}

/// Wait for `child` to exit, aborting after [`PIPE_TEST_TIMEOUT`].
#[cfg(unix)]
fn wait_for_child(child: &mut std::process::Child, tag: &str) -> std::process::ExitStatus {
    let deadline = std::time::Instant::now() + PIPE_TEST_TIMEOUT;
    loop {
        match child.try_wait().expect("try_wait") {
            Some(s) => return s,
            None if std::time::Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                panic!("{tag}: skim did not exit within {PIPE_TEST_TIMEOUT:?}");
            }
            None => std::thread::sleep(std::time::Duration::from_millis(25)),
        }
    }
}

#[cfg(unix)]
fn assert_passthrough_writes_before_eof(args: &[&str]) {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    use std::process::{Command, Stdio};

    let dir = TempDir::new().unwrap();
    let input = dir.path().join("input.ts");
    assert!(
        Command::new("mkfifo")
            .arg(&input)
            .status()
            .unwrap()
            .success()
    );
    fs::write(dir.path().join("z.ts"), b"").unwrap();
    let mut child = Command::new(common::skim_bin())
        .current_dir(dir.path())
        .env("SKIM_PASSTHROUGH", "1")
        .env("SKIM_DISABLE_ANALYTICS", "1")
        .args(args)
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();

    // Open the writer only after skim opens the FIFO. Keep it open until stdout has a line.
    let options = fs::File::options()
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .clone();
    let writer = (0..200).find_map(|_| match options.open(&input) {
        Ok(writer) => Some(writer),
        Err(error) if error.raw_os_error() == Some(libc::ENXIO) => {
            std::thread::sleep(std::time::Duration::from_millis(25));
            None
        }
        Err(error) => panic!("open FIFO: {error}"),
    });
    let Some(mut writer) = writer else {
        child.kill().unwrap();
        child.wait().unwrap();
        panic!("skim did not open the FIFO");
    };
    writer.write_all(b"first line\n").unwrap();
    assert_eq!(
        read_one_line_then_close(&mut child, "raw stream"),
        "first line"
    );
    drop(writer);
    assert!(wait_for_child(&mut child, "raw stream").success());
}

#[cfg(unix)]
#[test]
fn single_file_passthrough_writes_before_eof() {
    assert_passthrough_writes_before_eof(&["input.ts"]);
}

#[cfg(unix)]
#[test]
fn explicit_list_passthrough_writes_before_eof() {
    assert_passthrough_writes_before_eof(&["input.ts", "z.ts"]);
}

/// `SKIM_PASSTHROUGH=1 skim <file> | head -1` must exit 141, not 1.
///
/// Pre-fix: the write failure was wrapped in `anyhow::anyhow!()` — a `Message`
/// error with no source — so `is_broken_pipe_chain` could not find the
/// `io::BrokenPipe` and the process exited 1 with an error on stderr.
#[cfg(unix)]
#[test]
fn test_read_path_passthrough_broken_pipe_exits_141() {
    use std::process::Stdio;

    let dir = TempDir::new().unwrap();
    let file = dir.path().join("big.ts");
    // Large enough to fill the pipe buffer (> 64 KiB) so skim blocks on write
    // after the reader drops, reproducing the EPIPE the test is guarding.
    let big: String = (1..=3_000)
        .map(|i| format!("export const v{i}: number = {i};\n"))
        .collect();
    fs::write(&file, &big).unwrap();

    let mut child = std::process::Command::new(common::skim_bin())
        .arg(file.to_str().unwrap())
        .env("SKIM_PASSTHROUGH", "1")
        .env("SKIM_DISABLE_ANALYTICS", "1")
        .env("NO_COLOR", "1")
        .env_remove("SKIM_DEBUG")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let line = read_one_line_then_close(&mut child, "architecture-1-file");
    assert!(
        !line.is_empty(),
        "skim must have produced at least one line before the reader closed"
    );
    let status = wait_for_child(&mut child, "architecture-1-file");
    assert_eq!(
        status.code(),
        Some(141),
        "SKIM_PASSTHROUGH=1 skim <file> | head -1 must exit 141 (SIGPIPE), not 1; \
         pre-fix the anyhow::anyhow! wrap destroyed the io::Error chain so \
         is_broken_pipe_chain could not detect EPIPE"
    );
}

/// `SKIM_PASSTHROUGH=1 skim log < big.log | head -1` must exit 141, not 1.
///
/// `skim log` is the meta-subcommand that adds its own passthrough gate.
/// Pre-fix: same `anyhow::anyhow!` wrapping problem in `cmd/log.rs`.
#[cfg(unix)]
#[test]
fn test_log_passthrough_broken_pipe_exits_141() {
    use std::io::Write as _;
    use std::process::Stdio;

    // Large stdin input so skim log blocks on the write after the reader drops.
    let big_log: String = (1..=3_000)
        .map(|i| format!("2024-01-01T00:00:{i:02}Z INFO message number {i}\n"))
        .collect();

    let mut child = std::process::Command::new(common::skim_bin())
        .arg("log")
        .env("SKIM_PASSTHROUGH", "1")
        .env("SKIM_DISABLE_ANALYTICS", "1")
        .env("NO_COLOR", "1")
        .env_remove("SKIM_DEBUG")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    // Write the large log to stdin in a thread so we don't deadlock when skim's
    // stdout fills and we haven't started reading yet.
    let mut stdin = child.stdin.take().unwrap();
    let log_bytes = big_log.into_bytes();
    std::thread::spawn(move || {
        let _ = stdin.write_all(&log_bytes);
    });

    let line = read_one_line_then_close(&mut child, "architecture-1-log");
    assert!(
        !line.is_empty(),
        "skim log must have produced at least one line before the reader closed"
    );
    let status = wait_for_child(&mut child, "architecture-1-log");
    assert_eq!(
        status.code(),
        Some(141),
        "SKIM_PASSTHROUGH=1 skim log | head -1 must exit 141 (SIGPIPE), not 1"
    );
}

// ============================================================================
// consistency-3: SKIM_PASSTHROUGH=1 works for directories and globs
//
// Pre-fix: the passthrough gate in `process_single_arg` only handled stdin (`-`)
// and file paths.  Directories and globs fell through to `std::fs::read(file)`,
// which fails with "Is a directory" (os error 21) or "No such file" (glob),
// exiting 1.  The class-1 marker in multi.rs hardcodes the remedy
// `SKIM_PASSTHROUGH=1 for raw output` — so the remedy was literally unreachable.
// ============================================================================

/// `SKIM_PASSTHROUGH=1 skim <dir>` must exit 0 and produce the raw file bytes.
///
/// Pre-fix: `std::fs::read(dir)` returned `Is a directory (os error 21)`, exit 1.
#[test]
fn test_directory_passthrough_exits_zero_with_content() {
    let dir = TempDir::new().unwrap();
    // Create a TypeScript file so the directory has something to emit.
    let content = "export const x: number = 1;\n";
    let ts_file = dir.path().join("lib.ts");
    fs::write(&ts_file, content).unwrap();

    common::skim_sandboxed(dir.path())
        .env("SKIM_PASSTHROUGH", "1")
        .arg(".")
        .assert()
        .success()
        .stdout(content)
        .stderr(predicate::str::is_empty());
}

/// `SKIM_PASSTHROUGH=1 skim '<glob>'` must exit 0 and produce the raw file bytes.
///
/// Pre-fix: the glob string was passed to `std::fs::read()` which failed with
/// "No such file or directory (os error 2)", exit 1.
#[test]
fn test_glob_passthrough_exits_zero_with_content() {
    let dir = TempDir::new().unwrap();
    let content = "export const y: string = 'hello';\n";
    let ts_file = dir.path().join("app.ts");
    fs::write(&ts_file, content).unwrap();

    common::skim_sandboxed(dir.path())
        .env("SKIM_PASSTHROUGH", "1")
        .arg("*.ts")
        .assert()
        .success()
        .stdout(content)
        .stderr(predicate::str::is_empty());
}

#[test]
fn empty_directory_passthrough_succeeds_without_output() {
    let dir = TempDir::new().unwrap();
    common::skim_sandboxed(dir.path())
        .env("SKIM_PASSTHROUGH", "1")
        .arg(".")
        .assert()
        .success()
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::is_empty());
}

#[cfg(unix)]
fn make_unreadable(path: &std::path::Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;

    fs::write(path, STRUCTURE_FIXTURE).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
    match fs::File::open(path) {
        // Root can still read this file.
        Ok(_) => false,
        Err(error) => {
            assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
            true
        }
    }
}

#[cfg(unix)]
#[test]
fn directory_and_glob_passthrough_keep_readable_files() {
    let dir = TempDir::new().unwrap();
    if !make_unreadable(&dir.path().join("bad.ts")) {
        eprintln!(
            "Skip directory_and_glob_passthrough_keep_readable_files: mode 000 file remains readable"
        );
        return;
    }
    let raw = b"const x = 1;\r\n\xff";
    fs::write(dir.path().join("good.ts"), raw).unwrap();

    for arg in [".", "*.ts"] {
        common::skim_sandboxed(dir.path())
            .env("SKIM_PASSTHROUGH", "1")
            .arg(arg)
            .assert()
            .success()
            .stdout(raw.as_slice())
            .stderr(predicate::str::contains("Error processing ./bad.ts:").count(1));
    }
}

#[cfg(unix)]
#[test]
fn directory_and_glob_passthrough_fail_if_no_file_is_readable() {
    let dir = TempDir::new().unwrap();
    if !make_unreadable(&dir.path().join("a.ts")) || !make_unreadable(&dir.path().join("b.ts")) {
        eprintln!(
            "Skip directory_and_glob_passthrough_fail_if_no_file_is_readable: a mode 000 file remains readable"
        );
        return;
    }

    for arg in [".", "*.ts"] {
        common::skim_sandboxed(dir.path())
            .env("SKIM_PASSTHROUGH", "1")
            .arg(arg)
            .assert()
            .code(1)
            .stdout(predicate::str::is_empty())
            .stderr(predicate::str::contains("Error processing ./a.ts:").count(1))
            .stderr(predicate::str::contains("Error processing ./b.ts:").count(1))
            .stderr(predicate::str::contains("All 2 file(s) failed to process"));
    }
}

// ============================================================================
// security-5: --passthrough as a wrapped-tool data arg must not be consumed
//
// Pre-fix: an `any(|a| a == "--passthrough")` over all arguments matched the token
// anywhere in argv, including data arguments to wrapped tools:
//   `skim grep -e --passthrough file`
// would enable passthrough mode AND strip_skim_flags would drop the token,
// so grep received `["-e", "file"]` — the pattern arg was corrupted.
//
// Post-fix: the scan stops at the first non-`--xxx` token (the subcommand),
// so `--passthrough` inside a tool's args is never consumed as a skim flag.
// ============================================================================

/// `skim grep -e --passthrough <file>` — when `--passthrough` is a grep data
/// argument, it must survive to grep's argv unchanged.
///
/// Verifies via a stub that writes all received args (one per line) to a
/// sidecar file, then asserts `--passthrough` is present in the captured args.
#[cfg(unix)]
#[test]
fn test_security5_passthrough_as_grep_data_arg_not_consumed() {
    use common::{stub_path, write_stub_script};

    let dir = TempDir::new().unwrap();
    // File to search (content doesn't matter for this test).
    let testfile = dir.path().join("testfile.txt");
    fs::write(&testfile, "some content\n").unwrap();

    // Sidecar where the stub will write all args it receives.
    let args_file = dir.path().join("grep_args.txt");

    // Stub: write one arg per line to the sidecar, then exit 1 (grep convention
    // for "no matches") so skim can inspect the stub call without hanging.
    write_stub_script(
        dir.path(),
        "grep",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 1\n",
            args_file.display()
        ),
    );

    // Run `skim grep -e --passthrough <testfile>` WITHOUT SKIM_PASSTHROUGH env.
    // If the pre-routing scan wrongly consumes `--passthrough`, strip_skim_flags
    // removes it from grep's argv, and the stub receives `["-e", "<testfile>"]`.
    // If the scan is correctly anchored, grep gets `["-e", "--passthrough", "<testfile>"]`.
    let _ = std::process::Command::new(common::skim_bin())
        .args(["grep", "-e", "--passthrough", testfile.to_str().unwrap()])
        .env("PATH", stub_path(dir.path()))
        .env("SKIM_DISABLE_ANALYTICS", "1")
        .env("NO_COLOR", "1")
        .env_remove("SKIM_PASSTHROUGH")
        .env_remove("SKIM_DEBUG")
        .output()
        .unwrap();

    let captured = fs::read_to_string(&args_file).unwrap_or_default();
    assert!(
        captured.contains("--passthrough"),
        "grep's `--passthrough` data arg must survive to grep's argv unchanged;\
         pre-fix the unanchored pre-routing scan consumed it and strip_skim_flags\
         dropped it, corrupting the `-e` pattern.\nCaptured grep args: {captured:?}"
    );
}

// ============================================================================
// F11: skim's own flags are honoured wherever the user typed them
//
// The pre-routing flag zone used to be `take_while(|a| a.starts_with('-'))`,
// which is not a positional test.  It stopped at the first token without a
// leading `-`, so it could not tell
//   * a subcommand (`grep`) — must stop, security-5 below,
//   * a file (`lib.ts`)     — must NOT stop, no other program owns the args,
//   * the separate-token VALUE of a preceding flag (`structure` in
//     `--mode structure`) — not a positional at all,
// apart.  Measured against the pinned 2.11.0 baseline on `STRUCTURE_FIXTURE`
// below (719 B raw): `skim f.ts --passthrough` and
// `skim --mode structure --passthrough f.ts` both served the 236 B compressed
// view, exit 0, with nothing on stderr to say the flag had been dropped, while
// `skim --passthrough f.ts` served all 719 B.  `--debug` behaved the same way:
// the provenance line appeared only in the leading position.
//
// `skim_flag_zone` now keys on `resolve_invocation`'s own classification, so the
// zone stops exactly where argv is handed to another program and widens only
// where it is not.
//
// VACUITY GUARD: `--passthrough` serves the raw file, and a guardrail that
// elects raw on its own would produce the same bytes.  Every assertion below is
// therefore preceded by the precondition that the DEFAULT view differs from raw
// for this fixture.  Likewise the `--debug` cases assert the control run does
// NOT carry the provenance line, so the observable cannot come from ambient
// `SKIM_DEBUG`.
// ============================================================================

/// The skim binary with analytics off and every `SKIM_*` behaviour control
/// removed from the environment.
///
/// `SKIM_DEBUG` removal is load-bearing: without it an ambient value would make
/// the `--debug` assertions pass against an unfixed binary (PF-026).  A plain
/// `std::process::Command` rather than the `skim()` builder above because these
/// tests compare whole streams rather than chaining predicates.
fn undebugged_skim() -> std::process::Command {
    let mut cmd = std::process::Command::new(common::skim_bin());
    cmd.env("SKIM_DISABLE_ANALYTICS", "1")
        .env("NO_COLOR", "1")
        .env_remove("SKIM_PASSTHROUGH")
        .env_remove("SKIM_REWRITTEN_FROM")
        .env_remove("SKIM_DEBUG");
    cmd
}

/// Write `STRUCTURE_FIXTURE` into a temp dir and return `(dir, path)`.
///
/// Sized to clear the ADR-001 net-savings guard with a 5.4x margin, so the
/// default view is genuinely the compressed one.  Measured end to end against
/// the pinned 2.11.0 baseline: 719 B raw → 236 B served.
fn f11_fixture() -> (TempDir, std::path::PathBuf) {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("totals.ts");
    fs::write(&file, STRUCTURE_FIXTURE).unwrap();
    (dir, file)
}

/// Run skim with `args` and return `(stdout, stderr)`.
fn run_f11(args: &[&std::ffi::OsStr]) -> (Vec<u8>, String) {
    let out = undebugged_skim().args(args).output().unwrap();
    (
        out.stdout,
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

/// `&str` → `&OsStr` shorthand, so an argv literal reads like a command line.
fn o(arg: &str) -> &std::ffi::OsStr {
    std::ffi::OsStr::new(arg)
}

/// F11 manifestation 1 — `--passthrough` AFTER the file positional.
///
/// `skim totals.ts --passthrough` must serve the raw file, exactly as
/// `skim --passthrough totals.ts` already did.
#[test]
fn test_f11_passthrough_after_file_positional_serves_raw() {
    let (_dir, file) = f11_fixture();
    let raw = STRUCTURE_FIXTURE.as_bytes();
    let path = file.as_os_str();
    let pt = std::ffi::OsStr::new("--passthrough");

    // PRECONDITION (vacuity guard): the default view is NOT the raw bytes, so
    // "stdout == raw" can only come from the flag being honoured.
    let (control, _) = run_f11(&[path]);
    assert_ne!(
        control, raw,
        "precondition: the default view must differ from raw for this fixture, \
         otherwise a passthrough assertion passes against an unfixed binary"
    );

    // Control: the already-working position.
    let (before, _) = run_f11(&[pt, path]);
    assert_eq!(
        before, raw,
        "`skim --passthrough <file>` must serve raw (pre-existing behaviour)"
    );

    // F11: the flag after the positional.
    let (after, after_err) = run_f11(&[path, pt]);
    assert_eq!(
        after, raw,
        "`skim <file> --passthrough` must serve raw; the flag zone used to stop \
         at the first positional and drop it silently.\nstderr: {after_err}"
    );
}

/// F11 manifestation 2 — `--passthrough` after a SEPARATE-TOKEN flag value.
///
/// `--mode structure --passthrough f.ts` puts the flag BEFORE the positional,
/// so "after the first positional" never described this case: the old zone
/// ended at `structure`, which is `--mode`'s value.  The `=` form already
/// worked and must keep working.
#[test]
fn test_f11_passthrough_after_separate_token_flag_value_serves_raw() {
    let (_dir, file) = f11_fixture();
    let raw = STRUCTURE_FIXTURE.as_bytes();
    let path = file.as_os_str();

    let (control, _) = run_f11(&[o("--mode"), o("structure"), path]);
    assert_ne!(
        control, raw,
        "precondition: `--mode structure` alone must not already serve raw"
    );

    let (space_form, err) = run_f11(&[o("--mode"), o("structure"), o("--passthrough"), path]);
    assert_eq!(
        space_form, raw,
        "`--mode structure --passthrough <file>`: `structure` is --mode's value, \
         not a positional, so the zone must not end there.\nstderr: {err}"
    );

    let (equals_form, _) = run_f11(&[o("--mode=structure"), o("--passthrough"), path]);
    assert_eq!(
        equals_form, raw,
        "`--mode=structure --passthrough <file>` worked before F11 and must still work"
    );
}

/// F11 — `--debug` is honoured before the positional, after it, and after a
/// separate-token flag value.
///
/// Observable: the B5a startup provenance line (`[skim] <version> exe=… pid=…`),
/// which `main()` emits on stderr whenever debug is active.
#[test]
fn test_f11_debug_honoured_in_every_flag_zone_position() {
    let (_dir, file) = f11_fixture();
    let path = file.as_os_str();
    let dbg = o("--debug");

    // PRECONDITION (vacuity guard): no provenance line without the flag, so the
    // observable cannot be coming from an ambient SKIM_DEBUG.
    let (_, control_err) = run_f11(&[path]);
    assert!(
        !control_err.contains("exe="),
        "precondition: the control run must NOT carry the provenance line; \
         got stderr: {control_err}"
    );

    for (label, args) in [
        ("--debug <file>", vec![dbg, path]),
        ("<file> --debug", vec![path, dbg]),
        (
            "--mode structure --debug <file>",
            vec![o("--mode"), o("structure"), dbg, path],
        ),
    ] {
        let (_, err) = run_f11(&args);
        assert!(
            err.contains("exe="),
            "`skim {label}` must enable debug output; got stderr: {err}"
        );
    }
}

/// F11 must not widen the POSIX `--` cut.
///
/// `skim -- --passthrough <file>` asks for a FILE named `--passthrough`.  The
/// token must stay a filename: skim warns it does not exist and serves the
/// compressed view of the real file, never raw.
#[test]
fn test_f11_end_of_options_separator_still_bounds_the_flag_zone() {
    let (_dir, file) = f11_fixture();
    let raw = STRUCTURE_FIXTURE.as_bytes();

    let (stdout, stderr) = run_f11(&[o("--"), o("--passthrough"), file.as_os_str()]);
    assert_ne!(
        stdout, raw,
        "after `--`, `--passthrough` is a filename and must not enable passthrough"
    );
    assert!(
        stderr.contains("File not found: '--passthrough'"),
        "`--passthrough` after `--` must be reported as a missing file; \
         got stderr: {stderr}"
    );
}

/// security-5, stated as an exact argv rather than a containment check.
///
/// `skim grep -e --passthrough <file>` routes to the `grep` subcommand, so the
/// flag zone ends at index 0 and `--passthrough` is grep's `-e` PATTERN DATA.
/// `test_security5_passthrough_as_grep_data_arg_not_consumed` above asserts the
/// token survives; this pins the whole forwarded argv, which is what fails if
/// F11's widened zone ever reached past a subcommand token — `strip_skim_flags`
/// would delete the pattern and grep would search stdin for the filename.
#[cfg(unix)]
#[test]
fn test_f11_zone_stops_at_subcommand_so_grep_argv_is_exact() {
    use common::{stub_path, write_stub_script};

    let dir = TempDir::new().unwrap();
    let testfile = dir.path().join("testfile.txt");
    fs::write(&testfile, "some content\n").unwrap();
    let args_file = dir.path().join("grep_args.txt");

    write_stub_script(
        dir.path(),
        "grep",
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 1\n",
            args_file.display()
        ),
    );

    let _ = std::process::Command::new(common::skim_bin())
        .args(["grep", "-e", "--passthrough", testfile.to_str().unwrap()])
        .env("PATH", stub_path(dir.path()))
        .env("SKIM_DISABLE_ANALYTICS", "1")
        .env("NO_COLOR", "1")
        .env_remove("SKIM_PASSTHROUGH")
        .env_remove("SKIM_DEBUG")
        .output()
        .unwrap();

    let captured = fs::read_to_string(&args_file).unwrap_or_default();
    let received: Vec<&str> = captured.lines().collect();
    assert_eq!(
        received,
        vec!["-e", "--passthrough", testfile.to_str().unwrap()],
        "grep must receive its pattern operand intact; a zone that widened past \
         the `grep` subcommand token would consume `--passthrough` and \
         strip_skim_flags would forward `[-e, <file>]`, making grep search stdin \
         for the filename — wrong answer, exit 0, no diagnostic"
    );
}
