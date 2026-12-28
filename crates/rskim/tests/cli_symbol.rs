//! CLI integration tests for `skim FILE --symbol NAME` (issue 540, PR 2).
//!
//! `--symbol` prints the raw source lines of one named declaration. These tests
//! drive the real binary and pin the case table: one match, several matches,
//! qualified names, the refusals and their exit codes, and how the line bounds
//! and line numbers compose after the selection.
//!
//! Every test runs in a throw-away home through `common::skim_sandboxed`, which
//! gives the child its own parser cache, switches analytics off and pins the
//! working directory. File names are therefore relative and the headers of a
//! multi-match read are deterministic. The cache key of a symbol read is pinned
//! in `cli_cache.rs`. One test, the analytics guard at the end of this file,
//! switches analytics back on against a database and a cache of its own.
//!
//! The raw source of every expected output is sliced from the fixture itself,
//! so a test states which fixture lines a read must print and not a second copy
//! of their text.

use std::fs;
use std::path::Path;

use tempfile::TempDir;

mod common;

/// Geometry fixture. Line numbers (1-based) that the tests rely on:
///
/// | lines | declaration |
/// |-------|-------------|
/// | 2-5   | `struct Point` |
/// | 8-10  | `Point::new` |
/// | 12-15 | `Point::norm` |
/// | 18-20 | `struct Shape` |
/// | 23-25 | `Shape::norm` |
/// | 28-35 | `fn checksum` (8 lines) |
const RUST_SRC: &str = "\
//! Geometry helpers.
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    pub fn new(x: i32, y: i32) -> Self {
        Point { x, y }
    }

    pub fn norm(&self) -> i32 {
        let sq = |v: i32| v * v;
        sq(self.x) + sq(self.y)
    }
}

pub struct Shape {
    pub sides: u32,
}

impl Shape {
    pub fn norm(&self) -> u32 {
        self.sides
    }
}

pub fn checksum(data: &[u8]) -> u32 {
    let mut sum: u32 = 0;
    for byte in data {
        sum = sum.wrapping_mul(31);
        sum = sum.wrapping_add(u32::from(*byte));
    }
    sum
}
";

/// Two classes with a method of the same name.
const TS_SRC: &str = "\
class A {
  run(): number {
    return 1;
  }
}

class B {
  run(): number {
    return 2;
  }
}
";

/// A component declared after JSX. The plain TypeScript grammar cannot parse
/// the JSX and loses the later declaration (see the contrast check in the
/// test), so only the TSX grammar finds `Footer`.
const TSX_SRC: &str = "\
const banner = <div>hello</div>;

export function Footer() {
  return <footer>{banner}</footer>;
}
";

/// The result of one `skim` run.
struct Run {
    code: Option<i32>,
    stdout: String,
    stderr: String,
}

/// Write `content` to the file `name` inside `home`. Tests name the file by
/// that relative path on the command line.
fn put(home: &Path, name: &str, content: &str) {
    fs::write(home.join(name), content).unwrap();
}

/// Run `skim <args>` with `home` as the working directory and the sandbox.
fn run(home: &Path, args: &[&str]) -> Run {
    finish(common::skim_sandboxed(home).args(args).output())
}

/// Run `skim <args>` with `stdin` on standard input.
fn run_with_stdin(home: &Path, args: &[&str], stdin: &str) -> Run {
    finish(
        common::skim_sandboxed(home)
            .args(args)
            .write_stdin(stdin)
            .output(),
    )
}

fn finish(output: std::io::Result<std::process::Output>) -> Run {
    let output = output.expect("skim must start");
    Run {
        code: output.status.code(),
        stdout: String::from_utf8(output.stdout).expect("stdout is UTF-8"),
        stderr: String::from_utf8(output.stderr).expect("stderr is UTF-8"),
    }
}

/// A home with `lib.rs` (the geometry fixture) inside.
fn rust_home() -> TempDir {
    let home = TempDir::new().unwrap();
    put(home.path(), "lib.rs", RUST_SRC);
    home
}

/// Lines `first..=last` (1-based, inclusive) of `source`, each with its `\n`.
fn lines(source: &str, first: usize, last: usize) -> String {
    source
        .split_inclusive('\n')
        .skip(first - 1)
        .take(last - first + 1)
        .collect()
}

/// The part of a not-found message after `declarations: `.
fn listed_names(stderr: &str) -> &str {
    stderr
        .split_once("declarations: ")
        .unwrap_or_else(|| panic!("no declaration list in: {stderr}"))
        .1
        .trim_end()
}

/// Run `skim <args>` like [`run`], but with analytics switched ON.
///
/// The analytics database and the parser cache both live under `state`, a
/// directory of its own, so the run cannot reach the real database or the real
/// cache. Every other sandbox pin (home, config dirs, working directory) stays.
fn run_recording(home: &Path, state: &Path, args: &[&str]) -> Run {
    finish(
        common::skim_sandboxed(home)
            .env_remove("SKIM_DISABLE_ANALYTICS")
            .env("SKIM_ANALYTICS_DB", state.join("analytics.db"))
            .env("SKIM_CACHE_DIR", state.join("cache"))
            .args(args)
            .output(),
    )
}

/// The number of rows in the `token_savings` table of the database under
/// `state`. A missing table is a failure, not a count of zero: the caller has
/// already shown that a recording run creates it.
fn recorded_rows(state: &Path) -> i64 {
    let conn = rusqlite::Connection::open(state.join("analytics.db"))
        .expect("the analytics database must open");
    conn.query_row("SELECT COUNT(*) FROM token_savings", [], |row| row.get(0))
        .expect("the token_savings table must exist")
}

// ============================================================================
// TP-30 (AC-11): one match prints exactly the declaration lines
// ============================================================================

#[test]
fn one_match_prints_exactly_the_declaration_lines_and_a_marker_on_stderr() {
    // TP-30
    let home = rust_home();

    let out = run(home.path(), &["lib.rs", "--symbol", "Point"]);

    assert_eq!(out.code, Some(0));
    assert_eq!(
        out.stdout,
        lines(RUST_SRC, 2, 5),
        "stdout is the struct's source lines and nothing else"
    );
    assert_eq!(
        out.stderr,
        "[skim] --symbol \"Point\": lines 2-5 of 35 shown (1 above, 30 below not shown) \
         — omit --symbol for the whole file\n",
        "the marker states the lines above and below that stdout does not show"
    );
}

#[test]
fn a_declaration_that_ends_the_file_reports_no_lines_below() {
    // TP-30 (the boundary of the above/below count)
    let home = rust_home();

    let out = run(home.path(), &["lib.rs", "--symbol", "checksum"]);

    assert_eq!(out.code, Some(0));
    assert_eq!(out.stdout, lines(RUST_SRC, 28, 35));
    assert!(
        out.stderr
            .contains("lines 28-35 of 35 shown (27 above, 0 below not shown)"),
        "stderr: {}",
        out.stderr
    );
}

// ============================================================================
// TP-31 (AC-12): not found
// ============================================================================

#[test]
fn unknown_name_exits_1_and_lists_the_declaration_names_of_the_file() {
    // TP-31
    let home = rust_home();

    let out = run(home.path(), &["lib.rs", "--symbol", "nope"]);

    assert_eq!(out.code, Some(1));
    assert_eq!(out.stdout, "", "a failed read prints nothing on stdout");
    assert_eq!(
        out.stderr,
        "skim: no declaration named \"nope\" in \"lib.rs\"; declarations: \
         \"Point\", \"x\", \"y\", \"new\", \"norm\", \"Shape\", \"sides\", \"checksum\"\n"
    );
    assert!(
        !out.stderr.contains("node cap"),
        "a walk that finished must not blame the node cap"
    );
}

#[test]
fn unknown_name_lists_at_most_ten_names_and_puts_close_names_first() {
    // TP-31
    let home = TempDir::new().unwrap();
    let mut source: String = (0..14).map(|i| format!("fn f{i:02}() {{}}\n")).collect();
    source.push_str("fn the_RUN_loop() {}\n");
    put(home.path(), "many.rs", &source);

    let out = run(home.path(), &["many.rs", "--symbol", "run"]);

    assert_eq!(out.code, Some(1));
    let names = listed_names(&out.stderr);
    assert_eq!(
        names.matches('"').count(),
        20,
        "ten quoted names, two quotes each: {names}"
    );
    assert!(
        names.ends_with(", …"),
        "more names exist than are listed: {names}"
    );
    assert!(
        names.starts_with("\"the_RUN_loop\", \"f00\""),
        "the name that holds the query (ignoring case) comes first: {names}"
    );
}

// ============================================================================
// TP-32 (AC-12): two or more matches
// ============================================================================

#[test]
fn two_declarations_with_one_name_print_both_with_k_of_n_headers() {
    // TP-32
    let home = rust_home();

    let out = run(home.path(), &["lib.rs", "--symbol", "norm"]);

    let expected = format!(
        "==> lib.rs:12-15 norm (1 of 2) <==\n{}\n==> lib.rs:23-25 norm (2 of 2) <==\n{}",
        lines(RUST_SRC, 12, 15),
        lines(RUST_SRC, 23, 25),
    );
    assert_eq!(out.code, Some(0));
    assert_eq!(out.stdout, expected);
    assert_eq!(
        out.stderr,
        "[skim] --symbol \"norm\": 2 declarations, 7 of 35 lines shown (28 not shown) \
         — omit --symbol for the whole file\n"
    );
}

#[test]
fn two_macro_blocks_print_both_definitions_in_source_order() {
    let home = TempDir::new().unwrap();
    let source = "cfg_rt! {\n    fn box_send() { first(); }\n}\n\
                  cfg_rt! {\n    fn box_send() { second(); }\n}\n";
    put(home.path(), "lib.rs", source);

    let out = run(home.path(), &["lib.rs", "--symbol", "box_send"]);

    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(
        out.stdout,
        format!(
            "==> lib.rs:2-2 box_send (1 of 2) <==\n{}\n==> lib.rs:5-5 box_send (2 of 2) <==\n{}",
            lines(source, 2, 2),
            lines(source, 5, 5),
        )
    );
}

#[test]
fn a_declaration_that_contains_a_read_macro_prints_its_original_bytes() {
    let home = TempDir::new().unwrap();
    let source = "outer! {\r\n    pub mod selected {\r\n        inner! {\r\n            fn work() { /* café */ }\r\n        }\r\n    }\r\n}\r\n";
    put(home.path(), "lib.rs", source);

    let out = run(home.path(), &["lib.rs", "--symbol", "selected"]);

    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(out.stdout, lines(source, 2, 6));

    let method = run(home.path(), &["lib.rs", "--symbol", "selected::work"]);
    assert_eq!(method.code, Some(0), "{}", method.stderr);
    assert_eq!(method.stdout, lines(source, 4, 4));
}

#[test]
fn a_symbol_miss_counts_each_unread_block_with_the_whole_name_once() {
    let home = TempDir::new().unwrap();
    let source = "fn visible() {}\nbad! { needle => needle }\n\
                  bad! { needle => ignored }\nbad! { needle_extra => Needle }\n";
    put(home.path(), "lib.rs", source);

    let out = run(home.path(), &["lib.rs", "--symbol", "needle"]);

    assert_eq!(out.code, Some(1));
    assert_eq!(out.stdout, "");
    assert_eq!(
        out.stderr,
        "skim: no declaration named \"needle\" in \"lib.rs\"; declarations: \"visible\"; 2 macro blocks not read\n"
    );
}

#[test]
fn an_unread_block_with_only_a_partial_name_keeps_the_old_miss_text() {
    let home = TempDir::new().unwrap();
    put(home.path(), "lib.rs", "bad! { needle_extra => Needle }\n");

    let out = run(home.path(), &["lib.rs", "--symbol", "needle"]);

    assert_eq!(out.code, Some(1));
    assert_eq!(out.stdout, "");
    assert_eq!(
        out.stderr,
        "skim: no declaration named \"needle\" in \"lib.rs\"; declarations: (none)\n"
    );
}

#[test]
fn a_file_above_the_macro_size_limit_keeps_plain_definitions_and_reports_a_miss() {
    const MACRO_FILE_BYTE_LIMIT: usize = 1024 * 1024;
    let home = TempDir::new().unwrap();
    let source = format!(
        "fn visible() {{}}\nreadable! {{ fn needle() {{}} }}\n//{}\n",
        " ".repeat(MACRO_FILE_BYTE_LIMIT)
    );
    put(home.path(), "lib.rs", &source);

    let known = run(home.path(), &["lib.rs", "--symbol", "visible"]);
    assert_eq!(known.code, Some(0), "{}", known.stderr);
    assert_eq!(known.stdout, "fn visible() {}\n");
    assert_eq!(
        known.stderr,
        "[skim] --symbol \"visible\": lines 1-1 of 3 shown (0 above, 2 below not shown) — omit --symbol for the whole file\n"
    );

    let out = run(home.path(), &["lib.rs", "--symbol", "needle"]);
    assert_eq!(out.code, Some(1));
    assert_eq!(out.stdout, "");
    assert_eq!(
        out.stderr,
        "skim: no declaration named \"needle\" in \"lib.rs\"; declarations: \"visible\"; 1 macro block not read\n"
    );
}

#[test]
fn a_local_arrow_prints_its_exact_source_lines_in_ts_tsx_and_js() {
    let home = TempDir::new().unwrap();
    for (path, value) in [("a.ts", "1"), ("a.tsx", "<div />"), ("a.js", "2")] {
        let expected = format!("  const local = () => {{\n    return {value};\n  }};\n");
        put(
            home.path(),
            path,
            &format!("function outer() {{\n{expected}}}\n"),
        );

        let out = run(home.path(), &[path, "--symbol", "local"]);
        assert_eq!(out.code, Some(0), "{}", out.stderr);
        assert_eq!(out.stdout, expected, "{path}");
    }
}

#[test]
fn a_file_level_and_local_function_with_one_name_print_two_blocks() {
    let home = TempDir::new().unwrap();
    put(
        home.path(),
        "a.ts",
        "export function target() {}\nfunction outer() {\n  const target = () => {};\n}\n",
    );

    let out = run(home.path(), &["a.ts", "--symbol", "target"]);
    assert_eq!(out.code, Some(0), "{}", out.stderr);
    assert_eq!(
        out.stdout,
        concat!(
            "==> a.ts:1-1 target (1 of 2) <==\n",
            "export function target() {}\n\n",
            "==> a.ts:3-3 target (2 of 2) <==\n",
            "  const target = () => {};\n",
        )
    );
}

// ============================================================================
// A source line is printed once, so stdout stays near the file size
// ============================================================================

/// Same-name functions, the second inside the first.
const NESTED_SRC: &str = "\
fn f() {
    fn f() {
        1
    }
}
fn g() {}
";

#[test]
fn nested_same_name_declarations_print_each_line_once() {
    let home = TempDir::new().unwrap();
    put(home.path(), "lib.rs", NESTED_SRC);

    let out = run(home.path(), &["lib.rs", "--symbol", "f"]);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(
        out.stdout,
        format!(
            "==> lib.rs:1-5 f (1 of 2) <==\n{}\n==> lib.rs:2-4 f (2 of 2), lines shown above <==\n",
            lines(NESTED_SRC, 1, 5)
        )
    );
    assert_eq!(
        out.stderr,
        "[skim] --symbol \"f\": 2 declarations, 5 of 6 lines shown (1 not shown) \
         — omit --symbol for the whole file\n"
    );
}

#[test]
fn line_numbers_skip_the_headers_of_nested_same_name_declarations() {
    let home = TempDir::new().unwrap();
    put(home.path(), "lib.rs", NESTED_SRC);

    let out = run(home.path(), &["lib.rs", "--symbol", "f", "-n"]);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(
        out.stdout,
        "==> lib.rs:1-5 f (1 of 2) <==\n\
         1\tfn f() {\n\
         2\t    fn f() {\n\
         3\t        1\n\
         4\t    }\n\
         5\t}\n\
         \n\
         ==> lib.rs:2-4 f (2 of 2), lines shown above <==\n"
    );
}

#[test]
fn many_same_name_declarations_on_one_line_keep_stdout_near_the_file_size() {
    // A minified bundle: every match sits on the one line.
    const MATCHES: usize = 300;
    let home = TempDir::new().unwrap();
    let source = format!("{}\n", "fn f(){} ".repeat(MATCHES));
    put(home.path(), "min.rs", &source);

    let out = run(home.path(), &["min.rs", "--symbol", "f"]);

    // The empty line before a header plus the longest header any match gets.
    let per_match =
        format!("\n==> min.rs:1-1 f ({MATCHES} of {MATCHES}), lines shown above <==\n").len();
    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert!(
        out.stdout.len() <= source.len() + MATCHES * per_match,
        "{} bytes of stdout for a {} byte file",
        out.stdout.len(),
        source.len()
    );
    assert_eq!(
        out.stdout.matches(source.as_str()).count(),
        1,
        "the shared line must be printed once"
    );
    assert_eq!(
        out.stdout.matches("lines shown above").count(),
        MATCHES - 1,
        "every later header says its lines are shown above"
    );
}

// ============================================================================
// TP-33 (AC-12): qualified names
// ============================================================================

#[test]
fn rust_type_path_name_selects_only_the_method_inside_that_impl() {
    // TP-33
    let home = rust_home();

    let point = run(home.path(), &["lib.rs", "--symbol", "Point::norm"]);
    let shape = run(home.path(), &["lib.rs", "--symbol", "Shape::norm"]);

    assert_eq!(point.code, Some(0));
    assert_eq!(point.stdout, lines(RUST_SRC, 12, 15));
    assert!(
        point.stderr.contains("lines 12-15 of 35 shown"),
        "{}",
        point.stderr
    );
    assert_eq!(shape.code, Some(0));
    assert_eq!(shape.stdout, lines(RUST_SRC, 23, 25));
}

#[test]
fn typescript_dotted_name_selects_only_the_method_inside_that_class() {
    // TP-33
    let home = TempDir::new().unwrap();
    put(home.path(), "svc.ts", TS_SRC);

    let a = run(home.path(), &["svc.ts", "--symbol", "A.run"]);
    let b = run(home.path(), &["svc.ts", "--symbol", "B.run"]);

    assert_eq!(a.code, Some(0));
    assert_eq!(a.stdout, lines(TS_SRC, 2, 4));
    assert_eq!(b.code, Some(0));
    assert_eq!(b.stdout, lines(TS_SRC, 8, 10));
}

#[test]
fn a_qualifier_with_no_such_container_finds_nothing() {
    // TP-33 (the qualifier restricts the match; it is not ignored)
    let home = rust_home();

    let out = run(home.path(), &["lib.rs", "--symbol", "Circle::norm"]);

    assert_eq!(out.code, Some(1));
    assert_eq!(out.stdout, "");
    assert!(
        out.stderr
            .starts_with("skim: no declaration named \"Circle::norm\" in \"lib.rs\""),
        "stderr: {}",
        out.stderr
    );
}

// ============================================================================
// Markdown sections (issue 647)
// ============================================================================

#[test]
fn markdown_section_keeps_subsections_and_stops_before_the_next_peer() {
    let home = TempDir::new().unwrap();
    let source = "# Guide\n\n## Install ##\nSetup\n\n### Linux\nSteps\n\n## Usage\nRun\n";
    put(home.path(), "guide.md", source);

    for _ in 0..2 {
        let out = run(home.path(), &["guide.md", "--symbol", " Install "]);

        assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
        assert_eq!(out.stdout, lines(source, 3, 8));
        assert_eq!(
            out.stderr,
            "[skim] --symbol \"Install\": lines 3-8 of 10 shown (2 above, 2 below not shown) — omit --symbol for the whole file\n"
        );
    }
}

#[test]
fn symbol_cache_keeps_rust_and_markdown_reads_separate_in_both_orders() {
    let code = ["f.rs", "--symbol", "foo"];
    let heading = ["f.rs", "--symbol", "foo", "--language", "markdown"];
    let source = "fn foo() {}\n/*\n\n# foo\nText\n\n# End\n*/\n";
    let read_in_order = |order: [&[&str]; 4]| {
        let home = TempDir::new().unwrap();
        put(home.path(), "f.rs", source);
        order.map(|args| run(home.path(), args))
    };

    let [code_cold, heading_after_code, code_warm, heading_warm] =
        read_in_order([&code, &heading, &code, &heading]);
    let [heading_cold, code_after_heading, _, _] =
        read_in_order([&heading, &code, &heading, &code]);
    let outputs = |runs: [Run; 3]| runs.map(|out| (out.code, out.stdout));

    assert_eq!(
        [
            outputs([code_cold, code_warm, code_after_heading]),
            outputs([heading_cold, heading_warm, heading_after_code]),
        ],
        [
            std::array::from_fn(|_| (Some(0), lines(source, 1, 1))),
            std::array::from_fn(|_| (Some(0), lines(source, 4, 6))),
        ],
    );
}

#[test]
fn markdown_last_section_keeps_crlf_and_the_file_end() {
    let home = TempDir::new().unwrap();
    let section = "Usage\r\n-----\r\n\r\nRun without a final newline";
    let source = format!("# Guide\r\n\r\n{section}");
    put(home.path(), "guide.md", &source);

    let out = run(home.path(), &["guide.md", "--symbol", "Usage"]);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(out.stdout.as_bytes(), section.as_bytes());
    assert_eq!(
        out.stderr,
        "[skim] --symbol \"Usage\": lines 3-6 of 6 shown (2 above, 0 below not shown) — omit --symbol for the whole file\n"
    );
}

#[test]
fn duplicate_markdown_headings_print_numbered_blocks() {
    let home = TempDir::new().unwrap();
    let source = "# Guide\n## Usage\nFirst\n## Usage\nSecond\n";
    put(home.path(), "guide.md", source);

    let out = run(home.path(), &["guide.md", "--symbol", "Usage"]);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(
        out.stdout,
        format!(
            "==> guide.md:2-3 \"Usage\" (1 of 2) <==\n{}\n==> guide.md:4-5 \"Usage\" (2 of 2) <==\n{}",
            lines(source, 2, 3),
            lines(source, 4, 5),
        )
    );
    assert_eq!(
        out.stderr,
        "[skim] --symbol \"Usage\": 2 headings, 4 of 5 lines shown (1 not shown) — omit --symbol for the whole file\n"
    );
}

#[test]
fn markdown_heading_is_quoted_escaped_and_capped_in_headers_and_name_list() {
    let home = TempDir::new().unwrap();
    let prefix = "\u{1b}[31m ==> other.md:9-9 \"Fake\" (1 of 2) <== ";
    let name = format!("{prefix}{}UNLISTED_SUFFIX", "é".repeat(120));
    let source = format!("# {name}\nFirst\n# {name}\nSecond\n");
    put(home.path(), "guide.md", &source);

    let found = run(home.path(), &["guide.md", "--symbol", &name]);
    let missing = run(home.path(), &["guide.md", "--symbol", "absent"]);

    let display = format!(
        "\"\\u{{1b}}[31m ==> other.md:9-9 \\\"Fake\\\" (1 of 2) <== {}…\"",
        "é".repeat(119 - prefix.chars().count()),
    );
    assert_eq!(found.code, Some(0), "stderr: {}", found.stderr);
    assert_eq!(
        found.stdout,
        format!(
            "==> guide.md:1-2 {display} (1 of 2) <==\n{}\n==> guide.md:3-4 {display} (2 of 2) <==\n{}",
            lines(&source, 1, 2),
            lines(&source, 3, 4),
        )
    );
    assert_eq!(missing.code, Some(1));
    assert_eq!(missing.stdout, "");
    assert_eq!(
        missing.stderr,
        format!("skim: no heading named \"absent\" in \"guide.md\"; headings: {display}\n")
    );
}

#[test]
fn markdown_heading_label_caps_only_names_above_120_characters() {
    let home = TempDir::new().unwrap();
    let exact = "é".repeat(120);
    put(home.path(), "guide.md", &format!("# {exact}\n# {exact}z\n"));

    let out = run(home.path(), &["guide.md", "--symbol", "absent"]);

    assert_eq!(out.code, Some(1));
    assert_eq!(
        out.stderr,
        format!(
            "skim: no heading named \"absent\" in \"guide.md\"; headings: \"{exact}\", \"{}…\"\n",
            "é".repeat(119)
        )
    );
}

#[test]
fn markdown_no_match_exits_1_and_lists_heading_names() {
    let home = TempDir::new().unwrap();
    put(home.path(), "guide.md", "# Guide\n## Install\n");

    for name in ["install", "## Install"] {
        let out = run(home.path(), &["guide.md", "--symbol", name]);
        let headings = if name == "install" {
            "\"Install\", \"Guide\""
        } else {
            "\"Guide\", \"Install\""
        };

        assert_eq!(out.code, Some(1));
        assert_eq!(out.stdout, "");
        assert_eq!(
            out.stderr,
            format!("skim: no heading named {name:?} in \"guide.md\"; headings: {headings}\n")
        );
    }
}

#[test]
fn markdown_nesting_limit_exits_3_with_remedy_and_no_file_text() {
    const MARKER: &str = "SYMBOL_NESTING_FIXTURE_ONLY_79D4";
    let home = TempDir::new().unwrap();
    let source = format!("# Report\n\n{} {MARKER}\n", ">".repeat(200));
    put(home.path(), "deep.md", &source);

    let out = run(home.path(), &["deep.md", "--symbol", "Report"]);

    assert!(!out.stdout.contains(MARKER));
    assert!(!out.stderr.contains(MARKER));
    assert_eq!(out.stdout, "");
    assert_eq!(out.code, Some(3));
    assert_eq!(
        out.stderr,
        "skim: --symbol cannot read Markdown (file \"deep.md\"): markdown nesting depth exceeded \
         safety cap: 200 (max: 199); omit --symbol, or use --max-lines\n"
    );
}

#[test]
fn markdown_heading_walk_stop_is_reported_for_a_match_and_a_miss() {
    let home = TempDir::new().unwrap();
    let source = format!("{}# Final\n", "# Heading\n".repeat(10_000));
    put(home.path(), "guide.md", &source);

    let found = run(home.path(), &["guide.md", "--symbol", "Final"]);
    let missing = run(home.path(), &["guide.md", "--symbol", "absent"]);

    assert_eq!(found.code, Some(0), "stderr: {}", found.stderr);
    assert_eq!(found.stdout, "# Final\n");
    assert_eq!(
        found.stderr,
        "[skim] --symbol \"Final\": lines 10001-10001 of 10001 shown (10000 above, 0 below not shown); \
         the heading walk stopped at 10000 headings, so more headings with this name may exist — omit --symbol for the whole file\n"
    );
    assert_eq!(missing.code, Some(1));
    assert_eq!(missing.stdout, "");
    assert_eq!(
        missing.stderr,
        "skim: no heading named \"absent\" in \"guide.md\": the heading walk stopped at 10000 headings, \
         so the name may lie beyond it\n"
    );
}

// ============================================================================
// TP-34 (AC-12): Data formats exit 3
// ============================================================================

#[test]
fn data_formats_exit_3_and_name_the_language() {
    // TP-34
    let cases = [
        ("data.json", "{\"a\": 1}\n", "JSON"),
        ("data.yaml", "a: 1\n", "YAML"),
        ("data.toml", "a = 1\n", "TOML"),
    ];
    let home = TempDir::new().unwrap();
    for (file, content, language) in cases {
        put(home.path(), file, content);

        let out = run(home.path(), &[file, "--symbol", "a"]);

        assert_eq!(out.code, Some(3), "{file}: stderr {}", out.stderr);
        assert_eq!(out.stdout, "", "{file}");
        assert_eq!(
            out.stderr,
            format!("skim: --symbol does not support {language} (file \"{file}\")\n"),
            "{file}"
        );
    }
}

#[test]
fn a_file_with_no_detected_language_exits_3_and_the_language_flag_is_the_remedy() {
    // TP-34
    let home = TempDir::new().unwrap();
    put(home.path(), "LICENSE", "fn license_holder() {}\n");

    let refused = run(home.path(), &["LICENSE", "--symbol", "license_holder"]);
    let named = run(
        home.path(),
        &[
            "LICENSE",
            "--symbol",
            "license_holder",
            "--language",
            "rust",
        ],
    );

    assert_eq!(refused.code, Some(3));
    assert_eq!(
        refused.stderr,
        "skim: --symbol does not support a file with no detected language: \"LICENSE\" \
         (try --language)\n"
    );
    assert_eq!(named.code, Some(0), "stderr: {}", named.stderr);
    assert_eq!(named.stdout, "fn license_holder() {}\n");
}

// ============================================================================
// TP-35 (AC-12): .tsx uses the TSX grammar
// ============================================================================

#[test]
fn tsx_file_finds_a_component_declared_after_jsx() {
    // TP-35
    let home = TempDir::new().unwrap();
    put(home.path(), "page.tsx", TSX_SRC);
    // The same bytes under a `.ts` name are parsed with the plain TypeScript
    // grammar. If that grammar found `Footer` too, this test would not need
    // the TSX grammar to pass.
    put(home.path(), "page.ts", TSX_SRC);

    let tsx = run(home.path(), &["page.tsx", "--symbol", "Footer"]);
    let ts = run(home.path(), &["page.ts", "--symbol", "Footer"]);

    assert_eq!(tsx.code, Some(0), "stderr: {}", tsx.stderr);
    assert_eq!(tsx.stdout, lines(TSX_SRC, 3, 5));
    assert_eq!(
        ts.code,
        Some(1),
        "fixture check: the TypeScript grammar must lose Footer; stderr: {}",
        ts.stderr
    );
}

// ============================================================================
// TP-36 (AC-12): inputs that are not exactly one file exit 2
// ============================================================================

#[test]
fn stdin_exits_2() {
    // TP-36
    let home = rust_home();

    let out = run_with_stdin(
        home.path(),
        &["-", "--symbol", "norm", "--language", "rust"],
        RUST_SRC,
    );

    assert_eq!(out.code, Some(2));
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr, "skim: --symbol needs exactly one file path\n");
}

#[test]
fn two_files_exit_2() {
    // TP-36
    let home = rust_home();
    put(home.path(), "other.rs", "fn norm() {}\n");

    let out = run(home.path(), &["lib.rs", "other.rs", "--symbol", "norm"]);

    assert_eq!(out.code, Some(2));
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr, "skim: --symbol needs exactly one file path\n");
}

#[test]
fn a_glob_exits_2_even_when_it_matches_one_file() {
    // TP-36
    let home = rust_home();

    let out = run(home.path(), &["li*.rs", "--symbol", "norm"]);

    assert_eq!(out.code, Some(2));
    assert_eq!(out.stdout, "");
    assert_eq!(
        out.stderr,
        "skim: --symbol needs exactly one file path, not a glob: \"li*.rs\"\n"
    );
}

#[test]
fn an_existing_file_whose_name_holds_glob_characters_is_read_as_that_file() {
    // TP-36 (a route file such as `[id].tsx` is one file path, not a glob)
    let home = TempDir::new().unwrap();
    put(home.path(), "[id].tsx", TSX_SRC);

    let out = run(home.path(), &["[id].tsx", "--symbol", "Footer"]);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(out.stdout, lines(TSX_SRC, 3, 5));
}

#[test]
fn a_directory_exits_2() {
    // TP-36
    let home = rust_home();
    fs::create_dir(home.path().join("src")).unwrap();

    let out = run(home.path(), &["src", "--symbol", "norm"]);

    assert_eq!(out.code, Some(2));
    assert_eq!(out.stdout, "");
    assert_eq!(
        out.stderr,
        "skim: --symbol needs exactly one file path, not a directory: \"src\"\n"
    );
}

// ============================================================================
// TP-37 (AC-12): option mixes that cannot mean a symbol read exit 2
// ============================================================================

#[test]
fn an_empty_name_exits_2() {
    // TP-37
    let home = rust_home();

    let out = run(home.path(), &["lib.rs", "--symbol", ""]);

    assert_eq!(out.code, Some(2));
    assert_eq!(out.stdout, "");
    assert_eq!(out.stderr, "skim: --symbol needs a non-empty name\n");
}

#[test]
fn a_token_budget_exits_2() {
    // TP-37
    let home = rust_home();

    let out = run(
        home.path(),
        &["lib.rs", "--symbol", "norm", "--tokens", "50"],
    );

    assert_eq!(out.code, Some(2));
    assert_eq!(out.stdout, "");
    assert_eq!(
        out.stderr,
        "skim: --symbol does not combine with --tokens\n"
    );
}

#[test]
fn every_mode_other_than_full_exits_2_and_full_is_allowed() {
    // TP-37
    let home = rust_home();

    for mode in ["structure", "signatures", "types", "minimal", "pseudo"] {
        let out = run(
            home.path(),
            &["lib.rs", "--symbol", "Point", "--mode", mode],
        );

        assert_eq!(out.code, Some(2), "--mode {mode}: stderr {}", out.stderr);
        assert_eq!(out.stdout, "", "--mode {mode}");
        assert_eq!(
            out.stderr,
            format!(
                "skim: --symbol prints source lines and needs --mode full, not --mode \"{mode}\"\n"
            ),
            "--mode {mode}"
        );
    }

    let full = run(
        home.path(),
        &["lib.rs", "--symbol", "Point", "--mode", "full"],
    );
    assert_eq!(full.code, Some(0), "stderr: {}", full.stderr);
    assert_eq!(full.stdout, lines(RUST_SRC, 2, 5));
}

#[test]
fn a_name_with_control_bytes_is_quoted_in_the_message() {
    // TP-37
    let home = rust_home();

    let out = run(home.path(), &["lib.rs", "--symbol", "x\u{1b}[31mred\nline"]);

    assert_eq!(out.code, Some(1));
    assert!(
        out.stderr
            .starts_with("skim: no declaration named \"x\\u{1b}[31mred\\nline\" in "),
        "the name is printed with Debug escapes: {:?}",
        out.stderr
    );
    assert!(
        !out.stderr.contains('\u{1b}'),
        "no raw escape byte reaches the terminal: {:?}",
        out.stderr
    );
    assert_eq!(
        out.stderr.trim_end().lines().count(),
        1,
        "a newline in the name must not split the message: {:?}",
        out.stderr
    );
}

// ============================================================================
// TP-38, TP-39, TP-40 (AC-13): bounds and line numbers compose after the slice
// ============================================================================

#[test]
fn max_lines_bounds_the_slice_and_the_marker_counts_toward_the_bound() {
    // TP-38
    let home = rust_home();

    let out = run(
        home.path(),
        &["lib.rs", "--symbol", "checksum", "--max-lines", "4"],
    );

    assert_eq!(out.code, Some(0));
    assert_eq!(
        out.stdout,
        format!(
            "{}// ... (5 lines truncated) — SKIM_PASSTHROUGH=1 for full output\n",
            lines(RUST_SRC, 28, 30)
        ),
        "3 declaration lines, then the marker: 4 lines in all"
    );
    assert!(
        out.stderr.contains("lines 28-35 of 35 shown"),
        "the stderr notice still states the whole declaration: {}",
        out.stderr
    );
}

#[test]
fn line_numbers_start_at_the_first_line_of_the_declaration() {
    // TP-39
    let home = rust_home();

    let out = run(home.path(), &["lib.rs", "--symbol", "Point::norm", "-n"]);

    let expected: String = lines(RUST_SRC, 12, 15)
        .split_inclusive('\n')
        .enumerate()
        .map(|(offset, line)| format!("{}\t{line}", 12 + offset))
        .collect();
    assert_eq!(out.code, Some(0));
    assert_eq!(out.stdout, expected);
}

#[test]
fn last_lines_keeps_the_tail_of_the_slice_behind_a_leading_marker() {
    // TP-40
    let home = rust_home();

    let out = run(
        home.path(),
        &["lib.rs", "--symbol", "checksum", "--last-lines", "3"],
    );

    assert_eq!(out.code, Some(0));
    assert_eq!(
        out.stdout,
        format!(
            "// ... (6 lines above) — SKIM_PASSTHROUGH=1 for full output\n{}",
            lines(RUST_SRC, 34, 35)
        ),
        "the marker, then the last 2 declaration lines: 3 lines in all"
    );
}

#[test]
fn last_lines_with_line_numbers_numbers_the_tail_from_the_source() {
    // TP-39, TP-40
    let home = rust_home();

    let out = run(
        home.path(),
        &["lib.rs", "--symbol", "checksum", "--last-lines", "3", "-n"],
    );

    assert_eq!(out.code, Some(0));
    assert_eq!(
        out.stdout,
        "// ... (6 lines above) — SKIM_PASSTHROUGH=1 for full output\n34\t    sum\n35\t}\n"
    );
}

// ============================================================================
// TP-123 (AC-12): a walk that stops at the node cap
// ============================================================================

/// A Rust file of `count` constants. Each constant is eight syntax nodes, so
/// 20,000 of them are well above the 100,000-node cap of the declaration walk.
fn constants_source(count: usize) -> String {
    (0..count)
        .map(|i| format!("const C{i}: u32 = {i};\n"))
        .collect()
}

#[test]
fn no_match_in_a_file_above_the_node_cap_exits_1_and_names_both_caps() {
    // TP-123
    let home = TempDir::new().unwrap();
    let mut source = constants_source(20_000);
    source.push_str("fn late() {}\n");
    put(home.path(), "big.rs", &source);

    let out = run(home.path(), &["big.rs", "--symbol", "late"]);

    assert_eq!(out.code, Some(1));
    assert_eq!(out.stdout, "");
    assert_eq!(
        out.stderr,
        "skim: no declaration named \"late\" in \"big.rs\": the declaration walk stopped at its \
         syntax-node or depth cap (100000 nodes, depth 500), so the name may lie beyond it\n",
        "the walk never reached `late`, so the message must not claim the name is absent"
    );
}

#[test]
fn no_match_in_a_file_deeper_than_the_depth_cap_does_not_blame_only_the_node_cap() {
    // The file is tiny, so the depth cap stopped the walk and not the node cap.
    let home = TempDir::new().unwrap();
    let source = format!("fn deep() {{{}{}}}\n", "{".repeat(600), "}".repeat(600));
    put(home.path(), "deep.rs", &source);

    let out = run(home.path(), &["deep.rs", "--symbol", "missing"]);

    assert_eq!(out.code, Some(1), "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "");
    assert!(
        out.stderr.contains("syntax-node or depth cap"),
        "the message must name the depth cap as well: {}",
        out.stderr
    );
    assert!(
        !out.stderr.contains("(node cap)"),
        "the message must not blame only the node cap: {}",
        out.stderr
    );
}

#[test]
fn a_match_before_the_node_cap_is_found_and_the_notice_names_the_cap() {
    // TP-123 (the cap fails only a read that found nothing). A second `dup`
    // lies past the cap, so the reader sees one of two declarations; the
    // notice must say that more may exist.
    let home = TempDir::new().unwrap();
    let source = format!(
        "fn dup() {{}}\n{}fn dup() {{ 1 }}\n",
        constants_source(20_000)
    );
    put(home.path(), "big.rs", &source);

    let out = run(home.path(), &["big.rs", "--symbol", "dup"]);

    assert_eq!(out.code, Some(0), "stderr: {}", out.stderr);
    assert_eq!(out.stdout, "fn dup() {}\n");
    assert_eq!(
        out.stderr,
        "[skim] --symbol \"dup\": lines 1-1 of 20002 shown (0 above, 20001 below not shown); \
         the declaration walk stopped at its syntax-node or depth cap, so more declarations \
         with this name may exist — omit --symbol for the whole file\n"
    );
}

// ============================================================================
// A symbol read records no analytics row
// ============================================================================

#[test]
fn a_symbol_read_records_no_analytics_row() {
    // The row of a whole-file read counts the saved tokens. A symbol read shows
    // a selection of the file, so the same row would count the selection as a
    // saving. Every other test here runs with analytics off, so only this one
    // can see a symbol read that starts to record.
    let home = rust_home();
    let state = TempDir::new().unwrap();

    // Control: a whole-file read of the same file records a row in this exact
    // environment. The writer thread is joined before the process exits, so
    // the count is read after a finished write and not during one.
    let whole = run_recording(home.path(), state.path(), &["lib.rs"]);
    assert_eq!(whole.code, Some(0), "stderr: {}", whole.stderr);
    let before = recorded_rows(state.path());
    assert!(
        before >= 1,
        "the control read must record a row, or the checks below prove nothing"
    );

    let found = run_recording(
        home.path(),
        state.path(),
        &["lib.rs", "--symbol", "checksum"],
    );
    assert_eq!(found.code, Some(0), "stderr: {}", found.stderr);
    assert_eq!(found.stdout, lines(RUST_SRC, 28, 35));
    assert_eq!(
        recorded_rows(state.path()),
        before,
        "a successful symbol read must not add an analytics row"
    );

    let missing = run_recording(
        home.path(),
        state.path(),
        &["lib.rs", "--symbol", "no_such_name"],
    );
    assert_eq!(missing.code, Some(1), "stderr: {}", missing.stderr);
    assert_eq!(
        recorded_rows(state.path()),
        before,
        "a symbol read that finds nothing must not add an analytics row"
    );
}
