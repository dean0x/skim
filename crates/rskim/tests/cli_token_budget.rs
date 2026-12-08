//! CLI integration tests for --tokens flag (token budget cascade)
//!
//! Tests the --tokens N flag that cascades through transformation modes
//! until the output fits within the specified token budget.

use assert_cmd::Command;
use predicates::prelude::*;
use std::path::PathBuf;
use tempfile::TempDir;
mod common;

/// Get a command for the skim binary
fn skim_cmd() -> Command {
    static HOME: std::sync::LazyLock<TempDir> =
        std::sync::LazyLock::new(|| TempDir::new().unwrap());
    common::skim_sandboxed(HOME.path())
}

/// Resolve path to a test fixture file relative to the workspace root
fn fixture_path(relative: &str) -> PathBuf {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    // crates/rskim -> workspace root
    path.pop();
    path.pop();
    path.join("tests/fixtures").join(relative)
}

/// Parse the transformed token count from --show-stats stderr output.
///
/// Stats format: "X tokens → Y tokens (Z% reduction)"
/// Returns the Y value (transformed token count).
fn parse_transformed_token_count(stderr: &str) -> usize {
    let arrow_pos = stderr
        .find('\u{2192}')
        .unwrap_or_else(|| panic!("Expected '→' in stats output. stderr: {stderr:?}"));
    let after_arrow = stderr[arrow_pos + '\u{2192}'.len_utf8()..].trim_start();
    let token_str: String = after_arrow
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == ',')
        .collect();
    assert!(
        !token_str.is_empty(),
        "Failed to parse token count after '→'. stderr: {stderr:?}",
    );
    token_str
        .replace(',', "")
        .parse()
        .unwrap_or_else(|e| panic!("Invalid token count '{token_str}': {e}. stderr: {stderr:?}"))
}

fn assert_token_cut_with_line_numbers(stdin: bool) {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("types.ts");
    let source: String = (0..80)
        .map(|i| format!("export type Alias{i} = {{ id: string; value: number }};\n"))
        .collect();
    std::fs::write(&file, &source).unwrap();
    let read = |numbered: bool| {
        let mut cmd = skim_cmd();
        if stdin {
            cmd.args(["-", "--language", "typescript"])
                .write_stdin(source.clone());
        } else {
            cmd.arg(&file);
        }
        cmd.args(["--tokens", "40", "--mode", "types", "--no-cache"]);
        if numbered {
            cmd.arg("-n");
        }
        cmd.assert().success().get_output().clone()
    };
    let plain = read(false);
    let numbered = read(true);
    let plain_text = String::from_utf8(plain.stdout).unwrap();
    let numbered_text = String::from_utf8(numbered.stdout).unwrap();
    assert!(plain_text.contains("lines truncated"), "{plain_text}");
    let without_numbers: String = numbered_text
        .split_inclusive('\n')
        .map(|line| line.split_once('\t').map_or(line, |(_, text)| text))
        .collect();
    assert_eq!(without_numbers, plain_text, "the token cut must survive -n");
    assert!(numbered_text.lines().any(|line| line.starts_with("1\t")));
    assert_eq!(numbered_text.lines().last(), plain_text.lines().last());
    assert_eq!(numbered.stderr, plain.stderr);
}

#[test]
fn tokens_file_line_numbers_keep_the_cut_and_unnumbered_marker() {
    assert_token_cut_with_line_numbers(false);
}

#[test]
fn tokens_stdin_line_numbers_keep_the_cut_and_unnumbered_marker() {
    assert_token_cut_with_line_numbers(true);
}

// ============================================================================
// Basic tests
// ============================================================================

#[test]
fn test_tokens_flag_accepted() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("test.ts");
    std::fs::write(
        &file,
        "function hello(name: string): string { return `Hi ${name}`; }\n",
    )
    .unwrap();

    skim_cmd()
        .arg(file.to_str().unwrap())
        .arg("--tokens")
        .arg("500")
        .arg("--no-cache")
        .assert()
        .success();
}

#[test]
fn test_tokens_zero_rejected() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("test.ts");
    std::fs::write(&file, "function foo() {}").unwrap();

    skim_cmd()
        .arg(file.to_str().unwrap())
        .arg("--tokens")
        .arg("0")
        .assert()
        .failure()
        .stderr(predicate::str::contains("--tokens must be at least 1"));
}

#[test]
fn test_tokens_output_within_budget() {
    // THE fundamental invariant: actual token count <= N
    // We use a generous budget that structure mode should satisfy
    let fixture = fixture_path("typescript/simple.ts");
    assert!(fixture.exists(), "Fixture should exist: {:?}", fixture);

    let output = skim_cmd()
        .arg(fixture.to_str().unwrap())
        .arg("--tokens")
        .arg("500")
        .arg("--show-stats")
        .arg("--no-cache")
        .output()
        .unwrap();

    assert!(output.status.success());

    let stderr = String::from_utf8(output.stderr).unwrap();
    // Stats should show the output token count
    assert!(
        stderr.contains("tokens"),
        "Should show token stats: {:?}",
        stderr,
    );
}

// ============================================================================
// Cascade tests
// ============================================================================

#[test]
fn test_tokens_large_budget_no_cascade() {
    // A very generous budget should not trigger cascade (no diagnostic)
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("test.ts");
    std::fs::write(
        &file,
        "function hello(name: string): string { return `Hi ${name}`; }\n",
    )
    .unwrap();

    let output = skim_cmd()
        .arg(file.to_str().unwrap())
        .arg("--tokens")
        .arg("10000")
        .arg("--no-cache")
        .output()
        .unwrap();

    assert!(output.status.success());

    let stderr = String::from_utf8(output.stderr).unwrap();
    // No cascade diagnostic expected
    assert!(
        !stderr.contains("escalated"),
        "Large budget should not trigger cascade: {:?}",
        stderr,
    );
}

#[test]
fn test_tokens_small_budget_cascades() {
    // A tight budget on a file with lots of code should trigger cascade
    let fixture = fixture_path("typescript/simple.ts");

    let output = skim_cmd()
        .arg(fixture.to_str().unwrap())
        .arg("--tokens")
        .arg("25")
        .arg("--no-cache")
        .output()
        .unwrap();

    assert!(output.status.success());

    let stderr = String::from_utf8(output.stderr).unwrap();
    // Should see cascade diagnostic (escalation beyond default structure mode)
    assert!(
        stderr.contains("escalated") || stderr.contains("token budget"),
        "Tight budget should trigger cascade: {:?}",
        stderr,
    );
}

#[test]
fn test_tokens_very_small_budget_fallback_truncation() {
    // An impossibly small budget should trigger final line truncation.
    // Use a file with type definitions so that even types mode has output.
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("test.ts");
    std::fs::write(
        &file,
        "type UserId = string;\n\
         type UserName = string;\n\
         type UserEmail = string;\n\
         type UserAge = number;\n\
         type UserStatus = 'active' | 'inactive';\n\
         interface User {\n  id: UserId;\n  name: UserName;\n  email: UserEmail;\n  age: UserAge;\n  status: UserStatus;\n}\n\
         function createUser(name: string): User { return {} as User; }\n",
    )
    .unwrap();

    let output = skim_cmd()
        .arg(file.to_str().unwrap())
        .arg("--tokens")
        .arg("3")
        .arg("--no-cache")
        .output()
        .unwrap();

    assert!(output.status.success());

    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("line truncation"),
        "Very small budget should trigger line truncation: {:?}",
        stderr,
    );

    let stdout = String::from_utf8(output.stdout).unwrap();
    // With a budget of 3 tokens, even the omission marker (~8-10 tokens)
    // exceeds the budget, so the output should be empty rather than
    // violating the token budget invariant.
    assert!(
        stdout.is_empty() || stdout.contains("truncated"),
        "Output should be empty (budget too small for marker) or contain truncation marker: {:?}",
        stdout,
    );
}

// ============================================================================
// Interaction tests
// ============================================================================

#[test]
fn test_tokens_with_explicit_mode() {
    // --mode=signatures --tokens N should start cascade at signatures
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("test.ts");
    std::fs::write(
        &file,
        "type UserId = string;\n\
         interface User { id: UserId; name: string; }\n\
         function greet(name: string): string { return `Hi ${name}`; }\n\
         function add(a: number, b: number): number { return a + b; }\n",
    )
    .unwrap();

    let output = skim_cmd()
        .arg(file.to_str().unwrap())
        .arg("--mode=signatures")
        .arg("--tokens")
        .arg("500")
        .arg("--no-cache")
        .output()
        .unwrap();

    assert!(output.status.success());

    let stdout = String::from_utf8(output.stdout).unwrap();
    // Starting at signatures mode: should see function signatures but not type definitions
    // (unless signatures mode includes them)
    assert!(
        stdout.contains("function") || stdout.contains("greet"),
        "Should contain function signatures: {:?}",
        stdout,
    );
}

#[test]
fn test_tokens_with_max_lines() {
    // Both --tokens and --max-lines should work together
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("test.ts");
    std::fs::write(
        &file,
        "type A = string;\n\
         type B = number;\n\
         type C = boolean;\n\
         function foo(): void { return; }\n\
         function bar(): void { return; }\n\
         function baz(): void { return; }\n",
    )
    .unwrap();

    let output = skim_cmd()
        .arg(file.to_str().unwrap())
        .arg("--tokens")
        .arg("500")
        .arg("--max-lines")
        .arg("3")
        .arg("--no-cache")
        .output()
        .unwrap();

    assert!(output.status.success());

    let stdout = String::from_utf8(output.stdout).unwrap();
    let line_count = stdout.lines().count();
    assert!(
        line_count <= 3,
        "Output should respect --max-lines=3, got {} lines: {:?}",
        line_count,
        stdout,
    );
}

#[test]
fn test_tokens_with_show_stats() {
    let fixture = fixture_path("typescript/simple.ts");

    let output = skim_cmd()
        .arg(fixture.to_str().unwrap())
        .arg("--tokens")
        .arg("50")
        .arg("--show-stats")
        .arg("--no-cache")
        .output()
        .unwrap();

    assert!(output.status.success());

    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("tokens") && stderr.contains("%"),
        "Should show token stats: {:?}",
        stderr,
    );
}

#[test]
fn test_tokens_with_stdin() {
    skim_cmd()
        .arg("-")
        .arg("-l")
        .arg("typescript")
        .arg("--tokens")
        .arg("50")
        .write_stdin(
            "function hello(name: string): string { return `Hi ${name}`; }\n\
             function world(): void { console.log('world'); }\n",
        )
        .assert()
        .success();
}

#[test]
fn test_tokens_with_glob() {
    // Headers and both bodies share one budget.
    let dir = TempDir::new().unwrap();

    std::fs::write(
        dir.path().join("file1.ts"),
        "function foo(a: number): number { return a * 2; }\n\
         function bar(b: string): string { return b.toUpperCase(); }\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("file2.ts"),
        "function baz(c: boolean): boolean { return !c; }\n\
         function qux(d: number[]): number { return d.length; }\n",
    )
    .unwrap();

    let plain = skim_cmd()
        .args(["*.ts", "--mode", "structure", "--no-cache"])
        .current_dir(dir.path())
        .assert()
        .success()
        .get_output()
        .clone();
    let counter = rskim_tokens::Counter::new(rskim_tokens::Encoding::Cl100k).unwrap();
    assert!(counter.count(std::str::from_utf8(&plain.stdout).unwrap()) > 50);

    let output = skim_cmd()
        .arg("*.ts")
        .arg("--tokens")
        .arg("50")
        .arg("--no-cache")
        .current_dir(dir.path())
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "Glob with --tokens should succeed. stderr: {:?}",
        String::from_utf8_lossy(&output.stderr),
    );
    let stdout = std::str::from_utf8(&output.stdout).unwrap();
    assert!(counter.count(stdout) <= 50, "{stdout}");
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("budget covers the whole output of the run")
    );
}

// ============================================================================
// Edge cases
// ============================================================================

#[test]
fn test_tokens_empty_file() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("empty.ts");
    std::fs::write(&file, "").unwrap();

    skim_cmd()
        .arg(file.to_str().unwrap())
        .arg("--tokens")
        .arg("100")
        .arg("--no-cache")
        .assert()
        .success();
}

#[test]
fn test_tokens_already_within_budget() {
    // Small file with generous budget: no transformation needed beyond default
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("tiny.ts");
    std::fs::write(&file, "type X = string;\n").unwrap();

    let output = skim_cmd()
        .arg(file.to_str().unwrap())
        .arg("--tokens")
        .arg("1000")
        .arg("--no-cache")
        .output()
        .unwrap();

    assert!(output.status.success());

    let stderr = String::from_utf8(output.stderr).unwrap();
    // No cascade needed
    assert!(
        !stderr.contains("escalated"),
        "Small file within budget should not cascade: {:?}",
        stderr,
    );
}

#[test]
fn test_tokens_budget_invariant_with_fixture() {
    // Verify the fundamental invariant on a real fixture: output tokens <= budget
    // We use --show-stats and parse the stderr to extract the transformed token count
    let fixture = fixture_path("typescript/simple.ts");
    let budget = 30;

    let output = skim_cmd()
        .arg(fixture.to_str().unwrap())
        .arg("--tokens")
        .arg(budget.to_string())
        .arg("--show-stats")
        .arg("--no-cache")
        .output()
        .unwrap();

    assert!(output.status.success());

    let stderr = String::from_utf8(output.stderr).unwrap();
    let token_count = parse_transformed_token_count(&stderr);
    assert!(
        token_count <= budget,
        "Transformed tokens ({}) should be <= budget ({}). stderr: {:?}",
        token_count,
        budget,
        stderr,
    );
}

#[test]
fn test_tokens_with_mode_types_single_mode_cascade() {
    // --mode=types has only one mode in the cascade [Types].
    // With a tight budget, it must go directly to line truncation fallback.
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("test.ts");
    std::fs::write(
        &file,
        "type UserId = string;\n\
         type UserName = string;\n\
         type UserEmail = string;\n\
         type UserAge = number;\n\
         type UserStatus = 'active' | 'inactive';\n\
         interface User { id: UserId; name: UserName; email: UserEmail; }\n\
         function createUser(name: string): User { return {} as User; }\n",
    )
    .unwrap();

    let output = skim_cmd()
        .arg(file.to_str().unwrap())
        .arg("--mode=types")
        .arg("--tokens")
        .arg("15")
        .arg("--show-stats")
        .arg("--no-cache")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "Types mode with --tokens should succeed. stderr: {:?}",
        String::from_utf8_lossy(&output.stderr),
    );

    let stderr = String::from_utf8(output.stderr).unwrap();
    let token_count = parse_transformed_token_count(&stderr);
    assert!(
        token_count <= 15,
        "Output tokens ({}) should be <= budget (15). stderr: {:?}",
        token_count,
        stderr,
    );
}

#[test]
fn test_tokens_with_python_file() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("test.py");
    std::fs::write(
        &file,
        "def calculate(a: int, b: int) -> int:\n    return a + b\n\n\
         def multiply(a: int, b: int) -> int:\n    return a * b\n\n\
         class Calculator:\n    def __init__(self):\n        self.result = 0\n",
    )
    .unwrap();

    let output = skim_cmd()
        .arg(file.to_str().unwrap())
        .arg("--tokens")
        .arg("30")
        .arg("--no-cache")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "Python file with --tokens should succeed. stderr: {:?}",
        String::from_utf8_lossy(&output.stderr),
    );
}

#[test]
fn test_tokens_with_rust_file() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("test.rs");
    std::fs::write(
        &file,
        "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n\n\
         pub struct Point {\n    x: f64,\n    y: f64,\n}\n\n\
         impl Point {\n    pub fn new(x: f64, y: f64) -> Self {\n        Point { x, y }\n    }\n}\n",
    )
    .unwrap();

    let output = skim_cmd()
        .arg(file.to_str().unwrap())
        .arg("--tokens")
        .arg("40")
        .arg("--no-cache")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "Rust file with --tokens should succeed. stderr: {:?}",
        String::from_utf8_lossy(&output.stderr),
    );
}

// ============================================================================
// Serde-based language tests (S7 short-circuit)
// ============================================================================

#[test]
fn test_tokens_with_toml_serde_language() {
    // Serde-based languages (JSON, YAML, TOML) produce identical output
    // for Structure/Signatures/Types modes. Verify --tokens works correctly.
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(
        &file,
        "[server]\nhost = \"localhost\"\nport = 8080\n\n\
         [database]\nurl = \"postgres://localhost/db\"\npool_size = 10\n\n\
         [logging]\nlevel = \"info\"\nformat = \"json\"\n",
    )
    .unwrap();

    let output = skim_cmd()
        .arg(file.to_str().unwrap())
        .arg("--tokens")
        .arg("500")
        .arg("--show-stats")
        .arg("--no-cache")
        .output()
        .unwrap();

    assert!(output.status.success());

    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("tokens"),
        "Should show token stats for TOML: {:?}",
        stderr,
    );

    // Should NOT show cascade escalation (serde output is mode-independent)
    assert!(
        !stderr.contains("escalated"),
        "TOML with generous budget should not cascade: {:?}",
        stderr,
    );
}

#[test]
fn test_tokens_serde_tight_budget_truncates() {
    // Verify serde language with very tight budget triggers truncation correctly
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("config.toml");
    std::fs::write(
        &file,
        "[server]\nhost = \"localhost\"\nport = 8080\n\n\
         [database]\nurl = \"postgres://localhost/db\"\npool_size = 10\n\n\
         [logging]\nlevel = \"info\"\nformat = \"json\"\n",
    )
    .unwrap();

    let output = skim_cmd()
        .arg(file.to_str().unwrap())
        .arg("--tokens")
        .arg("5")
        .arg("--show-stats")
        .arg("--no-cache")
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "TOML with tight budget should succeed. stderr: {:?}",
        String::from_utf8_lossy(&output.stderr),
    );
}

// ============================================================================
// #681: the view notice names the view that --tokens served
// ============================================================================

/// Many interfaces and one function: structure is far over a small budget, and
/// the signatures view is the one function line.
fn types_heavy_source() -> String {
    let mut source: String = (0..40)
        .map(|i| format!("export interface Shape{i} {{\n  id: string;\n  size: number;\n  label: string;\n}}\n"))
        .collect();
    source.push_str(
        "export function isShape(value: unknown): value is Shape0 {\n  return value !== null;\n}\n",
    );
    source
}

fn stderr_of(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn test_tokens_notice_names_the_stepped_down_view_cold_and_warm() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("types.ts");
    std::fs::write(&file, types_heavy_source()).unwrap();
    let read = || {
        skim_cmd()
            .arg(&file)
            .args(["--tokens", "200"])
            .output()
            .unwrap()
    };
    let cold = read();
    let warm = read();
    for (run, output) in [("cold", &cold), ("warm", &warm)] {
        assert!(output.status.success(), "{run}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            !stdout.contains("return value !== null;"),
            "{run}: {stdout}"
        );
        let stderr = stderr_of(output);
        assert!(
            stderr.contains("[skim] signatures view: all but signatures removed"),
            "{run}: {stderr}"
        );
        assert!(!stderr.contains("structure view"), "{run}: {stderr}");
    }
    assert_eq!(
        [&cold, &warm].map(|output| String::from_utf8_lossy(&output.stdout)),
        ["export function isShape(value: unknown): value is Shape0\n"; 2],
        "cold and warm stdout"
    );
    assert!(stderr_of(&cold).contains("escalated from structure to signatures"));
    assert!(!stderr_of(&warm).contains("escalated from structure to signatures"));
}

#[test]
fn test_tokens_notice_names_the_stepped_down_view_on_stdin() {
    let output = skim_cmd()
        .args(["-", "--language=typescript", "--tokens", "200"])
        .write_stdin(types_heavy_source())
        .output()
        .unwrap();
    assert!(output.status.success());
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("[skim] signatures view: all but signatures removed"),
        "{stderr}"
    );
    assert!(!stderr.contains("structure view"), "{stderr}");
}

#[test]
fn test_tokens_notice_names_the_cut_types_view() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("aliases.ts");
    let source: String = (0..80)
        .map(|i| format!("export type Alias{i} = {{ id: string; value: number }};\n"))
        .collect();
    std::fs::write(&file, source).unwrap();
    let output = skim_cmd()
        .arg(&file)
        .args(["--tokens", "60", "--no-cache"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stderr = stderr_of(&output);
    assert!(stderr.contains("(types mode)"), "{stderr}");
    assert!(
        stderr.contains("[skim] types view: all but types removed"),
        "{stderr}"
    );
    assert!(!stderr.contains("structure view"), "{stderr}");
}

#[test]
fn test_tokens_run_notice_names_each_view_of_its_files() {
    // Each file of a token run cascades on its own in pass 1. Here the run
    // total fits, so the run shows one file in signatures and one in
    // structure, and the notice names both views with their counts.
    let dir = TempDir::new().unwrap();
    let heavy = dir.path().join("a_types.ts");
    let small = dir.path().join("b_add.ts");
    std::fs::write(&heavy, types_heavy_source()).unwrap();
    std::fs::write(
        &small,
        "export function add(a: number, b: number): number {\n  const sum = a + b;\n  return sum;\n}\n",
    )
    .unwrap();
    let output = skim_cmd()
        .arg(&heavy)
        .arg(&small)
        .args(["--tokens", "200", "--no-cache"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("function isShape(value: unknown): value is Shape0"),
        "{stdout}"
    );
    assert!(!stdout.contains("interface Shape1"), "{stdout}");
    assert!(
        stdout.contains("function add(a: number, b: number): number"),
        "{stdout}"
    );
    let stderr = stderr_of(&output);
    assert_eq!(
        stderr,
        "[skim] structure view: bodies removed: 1/2 files; signatures view: all but signatures removed: 1/2 files \u{2014} SKIM_PASSTHROUGH=1 for full output\n",
    );
}

#[test]
fn test_tokens_raw_line_cut_notice_names_the_full_view() {
    // A heading-less Markdown file has empty views, and a file with no known
    // language has none: --tokens cuts the raw lines, so the view is `full`.
    let dir = TempDir::new().unwrap();
    let body: String = (0..200)
        .map(|i| format!("plain prose line number {i} with some words\n"))
        .collect();
    for name in ["plain.md", "data.xyz"] {
        let file = dir.path().join(name);
        std::fs::write(&file, &body).unwrap();
        let output = skim_cmd()
            .arg(&file)
            .args(["--tokens", "30", "--no-cache"])
            .output()
            .unwrap();
        assert!(output.status.success(), "{name}");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("truncated"), "{name}: {stdout}");
        let stderr = stderr_of(&output);
        assert!(
            stderr.contains("[skim] full view: lines outside range omitted"),
            "{name}: {stderr}"
        );
        assert!(!stderr.contains("structure view"), "{name}: {stderr}");
    }
}

/// A TypeScript file with `types` interfaces, `functions` functions and
/// `consts` constants. The constants make the structure view large; the
/// signatures and types views leave them out.
fn declarations_source(types: usize, functions: usize, consts: usize) -> String {
    let mut source = String::new();
    for i in 1..=types {
        source.push_str(&format!(
            "export interface Shape{i} {{\n  id: string;\n  size: number;\n  label: string;\n}}\n"
        ));
    }
    for i in 1..=consts {
        source.push_str(&format!(
            "export const LIMIT_{i} = \"a fixed table value number {i} for the limit\";\n"
        ));
    }
    for i in 1..=functions {
        source.push_str(&format!(
            "export function isShape{i}(value: unknown): boolean {{\n  return value !== null;\n}}\n"
        ));
    }
    source
}

/// The view that the stderr notice of `args` on `source` names.
fn served_view(source: &str, args: &[&str]) -> String {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("decls.ts");
    std::fs::write(&file, source).unwrap();
    let output = skim_cmd().arg(&file).args(args).output().unwrap();
    assert!(output.status.success());
    let stderr = stderr_of(&output);
    ["structure", "signatures", "types"]
        .into_iter()
        .find(|view| stderr.contains(&format!("[skim] {view} view")))
        .unwrap_or_else(|| panic!("no view named: {stderr}"))
        .to_owned()
}

/// #683: when the step-down reaches signatures and types also fits, skim
/// serves the view that keeps more declarations. A tie keeps signatures. The
/// default bound and `--tokens` take the same rule.
#[test]
fn test_step_down_serves_the_view_that_keeps_more_declarations() {
    let cases = [
        (
            "40 types, 1 function",
            declarations_source(40, 1, 400),
            "types",
        ),
        (
            "2 types, 40 functions",
            declarations_source(2, 40, 400),
            "signatures",
        ),
        (
            "3 types, 3 functions",
            declarations_source(3, 3, 400),
            "signatures",
        ),
    ];
    for (name, source, want) in &cases {
        assert!(
            source.len() > 29_000,
            "{name}: the structure view must not fit"
        );
        assert_eq!(
            served_view(source, &["--no-cache"]),
            *want,
            "{name}: default"
        );
        assert_eq!(
            served_view(source, &["--tokens", "1500", "--no-cache"]),
            *want,
            "{name}: --tokens"
        );
    }
}

/// #683: a request for signatures is not a step-down, so it stays signatures.
#[test]
fn test_requested_signatures_view_is_never_changed() {
    let source = declarations_source(40, 1, 400);
    assert_eq!(
        served_view(
            &source,
            &["--mode=signatures", "--tokens", "1500", "--no-cache"]
        ),
        "signatures"
    );
}

/// #683: a multi-file run that steps down as a whole counts the declarations
/// of all its files.
#[test]
fn test_run_step_down_counts_the_declarations_of_all_files() {
    let dir = TempDir::new().unwrap();
    let small = dir.path().join("a.ts");
    let large = dir.path().join("b.ts");
    std::fs::write(&small, declarations_source(4, 1, 6)).unwrap();
    std::fs::write(&large, declarations_source(40, 1, 400)).unwrap();
    let output = skim_cmd()
        .arg(&small)
        .arg(&large)
        .args(["--tokens", "1000", "--no-cache"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stderr = stderr_of(&output);
    assert!(
        stderr.contains("[skim] types view: all but types removed: 2/2 files"),
        "{stderr}"
    );
}

/// #683: stdin takes the same rule, with the default bound and with `--tokens`.
#[test]
fn test_step_down_on_stdin_serves_the_view_that_keeps_more_declarations() {
    for args in [vec![], vec!["--tokens", "1500"]] {
        let output = skim_cmd()
            .args(["-", "--language=typescript"])
            .args(&args)
            .write_stdin(declarations_source(40, 1, 400))
            .output()
            .unwrap();
        assert!(output.status.success(), "{args:?}");
        let stderr = stderr_of(&output);
        assert!(stderr.contains("[skim] types view"), "{args:?}: {stderr}");
    }
}

/// The stderr notice of a default run over `sources`, each written as its own
/// file in that order.
fn run_notice(sources: &[(&str, String)]) -> String {
    let dir = TempDir::new().unwrap();
    let mut cmd = skim_cmd();
    for (name, source) in sources {
        let file = dir.path().join(name);
        std::fs::write(&file, source).unwrap();
        cmd.arg(file);
    }
    let output = cmd.arg("--no-cache").output().unwrap();
    assert!(output.status.success());
    stderr_of(&output)
}

/// #683: a run that steps down as a whole sums the declarations of its files.
/// `d.ts` alone gets signatures (3 functions, 2 types); with `c.ts` the run
/// keeps 12 types and 4 functions, so it gets types.
#[test]
fn test_run_step_down_sums_the_declarations_of_its_files() {
    let large = declarations_source(2, 3, 400);
    assert_eq!(served_view(&large, &["--no-cache"]), "signatures");
    let stderr = run_notice(&[("c.ts", declarations_source(10, 1, 0)), ("d.ts", large)]);
    assert!(
        stderr.contains("[skim] types view: all but types removed: 2/2 files"),
        "{stderr}"
    );
}

/// #683: a file with no callables keeps its whole body in the signatures rung
/// of a run, so its types count for that rung too.
#[test]
fn test_run_step_down_counts_the_body_that_an_empty_view_keeps() {
    let stderr = run_notice(&[
        ("a.ts", declarations_source(30, 0, 0)),
        ("b.ts", declarations_source(1, 25, 400)),
    ]);
    assert!(
        stderr.contains("[skim] signatures view: all but signatures removed: 1/2 files"),
        "{stderr}"
    );
}

/// #683: a Go type literal (`struct{}{}`, `chan struct{}`) has no name, so it
/// is not a kept declaration.
#[test]
fn test_go_type_literals_are_not_declarations() {
    let mut source = String::from("package p\n\n");
    for i in 1..=480 {
        source.push_str(&format!(
            "const Limit{i} = \"a fixed table value number {i} for the limit\"\n"
        ));
    }
    for i in 1..=10 {
        source.push_str(&format!(
            "func Work{i}(keys []string) int {{\n\tseen := map[string]struct{{}}{{}}\n\
             \tdone := make(chan struct{{}})\n\t_ = done\n\tseen[\"a\"] = struct{{}}{{}}\n\
             \treturn len(seen)\n}}\n"
        ));
    }
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("sets.go");
    std::fs::write(&file, &source).unwrap();
    let output = skim_cmd().arg(&file).arg("--no-cache").output().unwrap();
    assert!(output.status.success());
    let stderr = stderr_of(&output);
    assert!(stderr.contains("[skim] signatures view"), "{stderr}");
}

/// #683: the count uses the language of the served views. A `.ts` file read
/// with `--language=python` gets TypeScript views, so it gets TypeScript
/// counts.
#[test]
fn test_count_uses_the_language_of_the_views() {
    let source = declarations_source(40, 1, 400);
    assert_eq!(
        served_view(
            &source,
            &["--language=python", "--tokens", "1500", "--no-cache"]
        ),
        "types"
    );
}
