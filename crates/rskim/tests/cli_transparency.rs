//! E2E tests for the hook-rewrite transparency marker.
//!
//! The transparency marker is emitted to stderr when:
//! - `SKIM_REWRITTEN_FROM=<cat|head|tail>` is set in the environment, AND
//! - The served view differs from raw file bytes (mode != full, output != raw).
//!
//! It is NOT emitted when:
//! - The env var is absent (explicit `skim file.rs --mode=pseudo` invocation)
//! - The output is byte-identical to raw (e.g. `--mode=full`)
//! - The guardrail fired and raw bytes were served
//! - The file is a `.py` whose pseudo view happens to equal the raw content

use predicates::prelude::*;
use std::fs;
use tempfile::TempDir;
mod common;

fn skim_cmd() -> assert_cmd::Command {
    let mut cmd = common::skim();
    cmd.env_remove("SKIM_PASSTHROUGH");
    cmd.env_remove("SKIM_REWRITTEN_FROM");
    cmd
}

// ============================================================================
// Fixtures sized to survive the ADR-001 savings guard
// ============================================================================
//
// Every test below asserts that a lossy-view marker FIRES. A marker exists only
// when the guard actually serves the compressed view, so these fixtures are a
// precondition of the subject under test, not decoration.
//
// Since the 2026-09-24 amendment the guard charges the stderr disclosure it is
// about to print against the compressed side:
//
//     Keep  iff  compressed + marker < raw   (in BOTH bytes and cl100k tokens)
//
// A fixture that saves less than its own marker costs therefore serves raw —
// losslessly and correctly — and no marker fires. The previous fixtures here
// were 73-124 B, smaller than the 76-179 B markers they were meant to trigger.
//
// Marker cost, read off the pinned table in `output/mod.rs`
// (`test_lossy_view_marker_composed_cost_ceiling`):
//
//   structure 76 B / 22 t direct, 110 B / 30 t hook-origin;
//   pseudo    145 B / 35 t direct, 179 B / 43 t hook-origin.
//
// The pseudo rows moved (rust-02/consistency-13) when `mode_class_label` stopped
// naming annotations and decorators — constructs Rust and Go strip none of — and
// started naming the class pseudo removes in every language. They moved again
// (#742) when the clause started naming the function-body exception. Margins below are
// against the CURRENT cost; the origin form stays exactly 34 B / 8 t above the
// direct one.

/// Decorator- and type-dense TypeScript for `--mode=pseudo`.
///
/// Pseudo keeps bodies and parameter types and strips decorators, declaration
/// type annotations and semicolons — so the saving must come from annotation
/// density, not from body removal. (A body-heavy fixture barely moves pseudo:
/// measured 733 B of bodies yielded only 64 B / 14 t, far under the marker.)
///
/// Measured: raw 827 B / 179 t → pseudo 344 B / 77 t = saving 483 B / 102 t.
///   direct (145 B / 35 t): margin +338 B / +67 t — 3.3x / 2.9x the marker
///   hook   (179 B / 43 t): margin +304 B / +59 t — 2.7x / 2.4x the marker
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

/// Comment-dense Rust for `--mode=pseudo`, carrying the three constructs the
/// mode's old class clause wrongly claimed to remove.
///
/// `#[derive(Debug)]`, `<'a, T>` and the `where` clause are all API surface that
/// Rust pseudo PRESERVES: `strip_kinds` is empty for Rust, and Rust has no
/// decorators at all. The comment run is the only saving available, which is the
/// point — and it has to be large, because the ADR-001 guard charges the 145 B /
/// 35 t direct marker against it. Undersized, the guard serves raw, no marker
/// fires, and a `!stderr.contains("annotations")` assertion passes against an
/// empty stderr while proving nothing.
///
/// Sizing: 933 B raw, of which nine stripped comment lines are 683 B — so the
/// compressed view is ~250 B and the byte margin is ~+538 B, about 4.7x the
/// marker. The token side is stated as a BOUND rather than a measurement: those
/// nine lines carry 117 whitespace-separated words, and cl100k never merges a
/// word boundary away, so the token saving is at least 117 against a 35 t
/// marker. Neither axis is close enough for a tokeniser revision to flip the
/// guard's verdict.
const RUST_PSEUDO_FIXTURE: &str = r#"use std::collections::HashMap;
use std::fmt::Debug;

// STRAY: an item-level non-doc comment below the module header, which Rust
// STRAY: pseudo removes. This run is long on purpose: it is the ONLY saving
// STRAY: available here, because Rust's strip_kinds is empty and the mode's
// STRAY: other removal is the statement semicolon. Item-level is also load
// STRAY: bearing — a comment inside a function body is preserved by contract
// STRAY: and would contribute nothing to the margin this fixture needs.
#[derive(Debug)]
pub struct Cache<'a, T> {
    entries: HashMap<&'a str, T>,
}

// STRAY: a second item-level run, removed for the same reason. The file opens
// STRAY: with a `use` declaration rather than a comment, so there is no module
// STRAY: header block and every run below is removable residue.
impl<'a, T> Cache<'a, T>
where
    T: Clone + Debug,
{
    pub fn lookup(&self, key: &'a str) -> Option<&T> {
        self.entries.get(key)
    }
}
"#;

/// Body-heavy TypeScript for `--mode=structure`, which replaces each method
/// body with `{...}`.
///
/// Measured: raw 718 B / 193 t → structure 235 B / 58 t = saving 483 B / 135 t.
///   direct (76 B / 22 t):  margin +407 B / +113 t — 5.4x / 5.1x the marker
///   hook   (110 B / 30 t): margin +373 B / +105 t — 3.4x / 3.5x the marker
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
// Marker fires when origin tag is present and view differs
// ============================================================================

/// Tagged pseudo read of a TypeScript file: pseudo mode strips decorators and
/// declaration type annotations, so the view differs from raw bytes → marker
/// must appear.
#[test]
fn test_transparency_marker_fires_on_tagged_pseudo_read() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("lib.ts");
    // Parameter types are PRESERVED (E1/ADR-008); the saving comes from the
    // decorators and declaration annotations. Sized to clear the 179 B / 43 t
    // hook-origin marker with a +304 B / +59 t margin.
    fs::write(&file, PSEUDO_FIXTURE).unwrap();

    skim_cmd()
        .env("SKIM_REWRITTEN_FROM", "cat")
        .arg(&file)
        .arg("--mode=pseudo")
        .assert()
        .success()
        .stderr(predicate::str::contains("[skim] transformed view"))
        .stderr(predicate::str::contains("cat"))
        .stderr(predicate::str::contains("pseudo"))
        .stderr(predicate::str::contains("SKIM_PASSTHROUGH=1"));
}

// ============================================================================
// Marker fires without origin tag when view differs (B3 behavior)
// ============================================================================

/// After B3: `skim file.ts --mode=pseudo` without the env tag DOES emit a
/// lossy-view marker when the pseudo view differs from raw bytes.
///
/// ADR-011 class 1: loss-bearing markers are unconditional — they do not
/// require `SKIM_REWRITTEN_FROM` to be set.
///
/// Previously: "must NOT emit a marker" (pre-B3 behavior).
/// Now: marker fires whenever view_differs (B3 generalization).
#[test]
fn test_lossy_marker_fires_without_origin_tag_b3() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("lib.ts");
    // TypeScript pseudo mode strips decorators and non-parameter type annotations;
    // parameter types are preserved (E1/ADR-008). A plain function only loses its
    // semicolons, and a single-decorator class saves 20 B / 6 t — under the 145 B /
    // 35 t direct marker, so the guard would serve raw and no marker would fire.
    // This fixture clears it with a +338 B / +67 t margin.
    fs::write(&file, PSEUDO_FIXTURE).unwrap();

    skim_cmd()
        .arg(&file)
        .arg("--mode=pseudo")
        .arg("--no-cache")
        .assert()
        .success()
        // B3: marker fires even without SKIM_REWRITTEN_FROM.
        .stderr(predicate::str::contains("[skim]"))
        .stderr(predicate::str::contains("pseudo"));
}

// ============================================================================
// Marker is silent when output equals raw (--mode=full)
// ============================================================================

/// Full mode is byte-identical to raw — no marker even with origin tag.
#[test]
fn test_no_marker_when_output_equals_raw_full_mode() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("lib.rs");
    fs::write(&file, "pub fn add(a: i32, b: i32) -> i32 {\n    a + b\n}\n").unwrap();

    skim_cmd()
        .env("SKIM_REWRITTEN_FROM", "cat")
        .arg(&file)
        .arg("--mode=full")
        .assert()
        .success()
        // B3: marker still silent when view_differs=false (output == raw bytes).
        .stderr(predicate::str::is_empty());
}

// ============================================================================
// Marker is silent when guardrail fires (raw bytes served, view_differs=false)
// ============================================================================

/// When the fidelity guardrail fires (transformed output > raw bytes), skim serves
/// raw bytes, making `final_output == contents` and therefore `view_differs = false`.
/// The transparency marker must stay silent even though `SKIM_REWRITTEN_FROM` is set.
///
/// Fixture shape mirrors `cli_guardrail.rs::test_guardrail_triggers_when_output_inflates`:
/// 20 empty-body JS functions where structure mode replaces each `{ }` (3 bytes)
/// with ` {...}` (6 bytes), inflating the output past the raw budget.
#[test]
fn test_no_marker_when_guardrail_fires() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("inflating.ts");

    // 20 functions × ~18 bytes = ~360 bytes raw (well above guardrail activation size).
    // Each empty body `{ }` (3 bytes) → ` {...}` (6 bytes) = +3 bytes per function,
    // so the compressed output exceeds the raw size and the guardrail fires.
    let mut source = String::new();
    for i in 0..20 {
        source.push_str(&format!("function f{i}() {{ }}\n"));
    }
    assert!(
        source.len() >= 256,
        "fixture must be >= 256 bytes for guardrail, got {}",
        source.len()
    );
    fs::write(&file, &source).unwrap();

    let output = skim_cmd()
        .env("SKIM_DEBUG", "1")
        .env("SKIM_REWRITTEN_FROM", "cat")
        .arg(&file)
        .arg("--mode=structure")
        .arg("--no-cache")
        .output()
        .unwrap();

    let stderr = String::from_utf8_lossy(&output.stderr);

    // Guardrail must have fired — detectable via SKIM_DEBUG=1.
    assert!(
        stderr.contains("[skim:guardrail]"),
        "expected guardrail notice on stderr (with SKIM_DEBUG=1), got: {stderr}"
    );

    // Transparency marker must be absent — guardrail served raw bytes so view_differs=false.
    assert!(
        !stderr.contains("[skim] transformed view"),
        "transparency marker must be silent when guardrail serves raw bytes, got: {stderr}"
    );
}

// ============================================================================
// Marker names the mode (structure vs pseudo)
// ============================================================================

/// Structure-mode read: the marker names "structure", not "pseudo".
///
/// The assertions are UNCONDITIONAL, deliberately. They were previously wrapped
/// in `if !stderr.is_empty()`, so any change that emptied stderr turned the test
/// into a silent no-op that still reported green — and the ADR-001 savings guard
/// charging its own disclosure does exactly that to an undersized fixture. A
/// test that stops testing without failing is worse than one that fails, so the
/// marker's presence is asserted first and the fixture is sized to guarantee it.
#[test]
fn test_transparency_marker_names_structure_mode() {
    let dir = TempDir::new().unwrap();
    // Structure mode replaces each method body with `{...}`. Sized to clear the
    // 110 B / 30 t hook-origin marker with a +373 B / +105 t margin; the previous
    // 73 B fixture saved 23 B / 6 t and so was served raw.
    let file = dir.path().join("api.ts");
    fs::write(&file, STRUCTURE_FIXTURE).unwrap();

    let stderr_bytes = skim_cmd()
        .env("SKIM_REWRITTEN_FROM", "cat")
        .arg(&file)
        .arg("--mode=structure")
        .arg("--no-cache")
        .output()
        .unwrap()
        .stderr;
    let stderr = String::from_utf8_lossy(&stderr_bytes);

    // B3/B4 format with SKIM_REWRITTEN_FROM=cat, as `output::lossy_view_marker`
    // composes it (origin arm, single file) over `mode_class_label("structure")`
    // and `ELISION_HINT`:
    //
    //   [skim] transformed view (cat → skim --mode=structure): bodies removed — SKIM_PASSTHROUGH=1 for full output
    //
    // The origin arm names the mode ONCE, inside the reproduced command; the
    // duplicated `structure view:` clause this comment used to quote was removed
    // with the arm that emitted it.
    assert!(
        stderr.contains("[skim] transformed view"),
        "the marker must fire: an empty stderr means the guard served raw, and \
         this assertion is what stops that from passing silently; got: {stderr:?}"
    );
    // Pinned against the quoted format above — a bare `contains("structure")`
    // leaves the wording free to drift, which is how the stale quote survived.
    // The costs of this exact line are themselves pinned in `output/mod.rs`
    // (`test_lossy_view_marker_composed_cost_ceiling`), so the ADR-001 charge
    // and the text the reader receives cannot diverge unnoticed.
    assert!(
        stderr.contains(
            "[skim] transformed view (cat \u{2192} skim --mode=structure): bodies removed \
             \u{2014} SKIM_PASSTHROUGH=1 for full output"
        ),
        "marker format moved; got: {stderr}"
    );
    assert!(
        stderr.contains("structure"),
        "transparency marker must name 'structure' mode; got: {stderr}"
    );
    assert!(
        !stderr.contains("pseudo"),
        "transparency marker must not name 'pseudo' for structure mode; got: {stderr}"
    );
}

/// Rust pseudo: the marker must not name constructs Rust keeps.
///
/// `mode_class_label("pseudo")` used to read "annotations, decorators removed",
/// which was false for 7 of the 15 supported languages — Rust strips neither.
/// Its `strip_kinds` is empty, so lifetimes, generic parameters, `where` clauses
/// and attribute items are all preserved as API surface, and Rust has no
/// decorators to remove. An ADR-011 class-1 marker naming them told the reader
/// their code had lost something that is still on screen.
///
/// Rust is the discriminating language for that clause, so this is where it gets
/// pinned: the clause below is `mode_class_label`'s current `"pseudo"` arm
/// (`crates/rskim/src/output/mod.rs`, whose composed 145 B cost is pinned by
/// `test_lossy_view_marker_composed_cost_ceiling`), and the stdout assertions
/// name the three constructs the old wording libelled.
///
/// The fixture's comment mass is a PRECONDITION, not decoration — see
/// [`RUST_PSEUDO_FIXTURE`]. Without it the guard serves raw, stderr is empty,
/// and every negative assertion here passes for the wrong reason; the positive
/// assertion on the marker line is what stops that.
#[test]
fn test_rust_pseudo_marker_does_not_name_constructs_rust_keeps() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("cache.rs");
    fs::write(&file, RUST_PSEUDO_FIXTURE).unwrap();

    let output = skim_cmd()
        .arg(&file)
        .arg("--mode=pseudo")
        .arg("--no-cache")
        .output()
        .unwrap();

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    // Direct form (no `SKIM_REWRITTEN_FROM`), pinned whole rather than by a bare
    // `contains("pseudo")` — the wording is the subject of this test.
    assert!(
        stderr.contains(
            "[skim] pseudo view: non-doc comments outside functions and the \
             module header, and any syntax noise removed \u{2014} SKIM_PASSTHROUGH=1 \
             for full output"
        ),
        "the direct-form pseudo marker must fire and must read as \
         `mode_class_label` composes it; an empty stderr means the ADR-001 guard \
         served raw and the fixture is undersized. got: {stderr:?}"
    );
    assert!(
        !stderr.contains("annotations"),
        "Rust pseudo strips no annotations — the marker must not claim it does; \
         got: {stderr:?}"
    );
    assert!(
        !stderr.contains("decorators"),
        "Rust has no decorators — the marker must not claim to remove them; \
         got: {stderr:?}"
    );

    // The constructs the retired clause named are all still on screen.
    for kept in ["#[derive(Debug)]", "<'a, T>", "where"] {
        assert!(
            stdout.contains(kept),
            "Rust pseudo preserves {kept} as API surface; got: {stdout}"
        );
    }
    // ...and the class the clause DOES name is gone, so the disclosure is true
    // rather than merely harmless.
    assert!(
        !stdout.contains("STRAY"),
        "item-level non-doc comments must be removed — otherwise the marker's \
         one remaining claim is false too; got: {stdout}"
    );
}

// ============================================================================
// The comment clause agrees with the view in every language (#742)
// ============================================================================

/// One file per language: a module header, a comment inside a function body,
/// a comment inside a function with no block body where the language has one
/// (`EXPR_KEPT`: an arrow or expression body, a closure, a lambda, a subshell
/// function), and a run of top-level `STRAY` comments. The run is the only
/// saving, sized so the ADR-001 guard serves the view and the marker fires.
/// SQL has no functions, so its file checks the header and the run only.
fn comment_clause_fixtures() -> Vec<(&'static str, String)> {
    let stray = |prefix: &str| -> String {
        (1..=20)
            .map(|n| format!("{prefix} STRAY top-level comment {n}, long enough to cost bytes\n"))
            .collect()
    };
    let slash = stray("//");
    let hash = stray("#");
    let dash = stray("--");
    vec![
        (
            "a.py",
            format!(
                "# HEADER_KEPT\nimport os\n\ndef f(x):\n    # BODY_KEPT\n    return x\n\n\
                 g = lambda x: (\n    x  # EXPR_KEPT\n    * 2\n)\n\n{hash}"
            ),
        ),
        (
            "a.ts",
            format!(
                "// HEADER_KEPT\nimport x from \"y\";\n\nexport function f(a: number): number {{\n  \
                 // BODY_KEPT\n  return a;\n}}\n\nexport const g = (a: number) => a /* EXPR_KEPT */ * 2;\n\n{slash}"
            ),
        ),
        (
            "a.js",
            format!(
                "// HEADER_KEPT\nimport x from \"y\";\n\nexport function f(a) {{\n  // BODY_KEPT\n  \
                 return a;\n}}\n\nexport const g = (a) => a /* EXPR_KEPT */ * 2;\n\n{slash}"
            ),
        ),
        (
            "a.rs",
            format!(
                "// HEADER_KEPT\nuse std::io;\n\nfn f(x: i32) -> i32 {{\n    // BODY_KEPT\n    x\n}}\n\n\
                 static G: fn(i32) -> i32 = |x| x /* EXPR_KEPT */ * 2;\n\n{slash}"
            ),
        ),
        (
            "a.go",
            format!(
                "// HEADER_KEPT\npackage main\n\nfunc f(x int) int {{\n\t// BODY_KEPT\n\treturn x\n}}\n\n{slash}"
            ),
        ),
        (
            "a.java",
            format!(
                "// HEADER_KEPT\npackage p;\n\nclass C {{\n    int f(int x) {{\n        // BODY_KEPT\n        \
                 return x;\n    }}\n\n    java.util.function.IntUnaryOperator g = x -> x /* EXPR_KEPT */ * 2;\n}}\n\n{slash}"
            ),
        ),
        (
            "a.c",
            format!(
                "// HEADER_KEPT\n#include <stdio.h>\n\nint f(int x) {{\n    // BODY_KEPT\n    return x;\n}}\n\n{slash}"
            ),
        ),
        (
            "a.cpp",
            format!(
                "// HEADER_KEPT\n#include <cstdio>\n\nint f(int x) {{\n    // BODY_KEPT\n    return x;\n}}\n\n{slash}"
            ),
        ),
        (
            "a.cs",
            format!(
                "// HEADER_KEPT\nusing System;\n\nclass C {{\n    int F(int x) {{\n        // BODY_KEPT\n        \
                 return x;\n    }}\n\n    int G(int x) => x /* EXPR_KEPT */ * 2;\n}}\n\n{slash}"
            ),
        ),
        (
            "a.rb",
            format!(
                "# HEADER_KEPT\nrequire \"x\"\n\ndef f(x)\n  # BODY_KEPT\n  x\nend\n\n\
                 g = ->(x) {{\n  # EXPR_KEPT\n  x\n}}\n\n{hash}"
            ),
        ),
        (
            "a.kt",
            format!(
                "// HEADER_KEPT\npackage p\n\nfun f(x: Int): Int {{\n    // BODY_KEPT\n    return x\n}}\n\n\
                 fun g(x: Int) = x /* EXPR_KEPT */ * 2\n\n{slash}"
            ),
        ),
        (
            "a.swift",
            format!(
                "// HEADER_KEPT\nimport Foundation\n\nfunc f(x: Int) -> Int {{\n    // BODY_KEPT\n    return x\n}}\n\n\
                 let g = {{ (x: Int) in x /* EXPR_KEPT */ * 2 }}\n\n{slash}"
            ),
        ),
        (
            "a.sh",
            format!(
                "#!/bin/bash\n# HEADER_KEPT\nset -e\n\nf() {{\n  # BODY_KEPT\n  echo 1\n}}\n\n\
                 g() (\n  # EXPR_KEPT\n  echo 2\n)\n\n{hash}"
            ),
        ),
        (
            "a.sql",
            format!("-- HEADER_KEPT\nCREATE TABLE t (x INT);\n\n{dash}"),
        ),
    ]
}

/// The pseudo and minimal markers name the comments they remove. Each claim
/// in the clause is checked against the view, in every tree-sitter code
/// language: the module header and every comment inside a function stay, and
/// the top-level run goes. The old clause, "non-doc comments below the module
/// header", claimed the body comments were gone while they were on screen,
/// and a function with no block body lost its comments (#742).
#[test]
fn test_comment_clause_agrees_with_the_view_in_every_language() {
    let dir = TempDir::new().unwrap();
    let cases = [
        (
            "pseudo",
            "non-doc comments outside functions and the module header, and any \
             syntax noise removed",
        ),
        (
            "minimal",
            "non-doc comments outside functions and the module header removed",
        ),
    ];
    for (name, source) in comment_clause_fixtures() {
        let file = dir.path().join(name);
        fs::write(&file, &source).unwrap();
        for (mode, clause) in cases {
            let output = skim_cmd()
                .arg(&file)
                .arg(format!("--mode={mode}"))
                .arg("--no-cache")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            let marker =
                format!("[skim] {mode} view: {clause} \u{2014} SKIM_PASSTHROUGH=1 for full output");
            assert!(
                stderr.contains(&marker),
                "{name} --mode={mode}: the marker must fire with the clause; an empty \
                 stderr means the guard served raw and the fixture is undersized. \
                 got: {stderr:?}"
            );
            for kept in ["BODY_KEPT", "EXPR_KEPT"] {
                if source.contains(kept) {
                    assert!(
                        stdout.contains(kept),
                        "{name} --mode={mode}: the clause says comments inside a function \
                         stay, so {kept} must stay; got: {stdout}"
                    );
                }
            }
            assert!(
                stdout.contains("HEADER_KEPT"),
                "{name} --mode={mode}: the clause says the module header stays; got: {stdout}"
            );
            assert!(
                !stdout.contains("STRAY"),
                "{name} --mode={mode}: the clause says top-level comments are removed; \
                 got: {stdout}"
            );
        }
    }
}

// ============================================================================
// head tag with --max-lines
// ============================================================================

/// head tag with `--max-lines`: the test drives `--mode=structure` explicitly via
/// `SKIM_REWRITTEN_FROM=head` and the `--mode=structure` argument — it is
/// independent of what the head rewrite handler actually emits (which has changed
/// over time: pseudo → structure → full).  Structure mode strips the function body,
/// guaranteeing the view differs from raw bytes, so the transparency marker must
/// appear and must name `head`.
#[test]
fn test_transparency_marker_with_head_tag() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("main.ts");
    // Structure mode strips the method bodies. Sized to clear the marker on its
    // own merits (+373 B / +105 t against the 110 B / 30 t hook-origin cost), so
    // the marker is guaranteed whether or not the `--max-lines` bound engages.
    fs::write(&file, STRUCTURE_FIXTURE).unwrap();

    skim_cmd()
        .env("SKIM_REWRITTEN_FROM", "head")
        .arg(&file)
        .arg("--mode=structure")
        .arg("--max-lines=10")
        .assert()
        .success()
        .stderr(predicate::str::contains("[skim] transformed view"))
        .stderr(predicate::str::contains("head"))
        .stderr(predicate::str::contains("SKIM_PASSTHROUGH=1"));
}

// ============================================================================
// Multi-file aggregate — exactly one marker line
// ============================================================================

/// Multi-file: when multiple files differ, only ONE aggregate marker is emitted.
/// Uses TypeScript files so pseudo mode definitely changes the output.
#[test]
fn test_multi_file_aggregate_marker_emitted_once() {
    let dir = TempDir::new().unwrap();
    let f1 = dir.path().join("a.ts");
    let f2 = dir.path().join("b.ts");
    // TS pseudo mode strips decorators → view differs from raw. Parameter types preserved (E1).
    fs::write(
        &f1,
        "@service()\nexport class Foo {\n  private x: number;\n  foo(x: number): number { return x * 2; }\n}\n",
    )
    .unwrap();
    fs::write(
        &f2,
        "@service()\nexport class Bar {\n  private x: number;\n  bar(x: number): number { return x + 1; }\n}\n",
    )
    .unwrap();

    let stderr_bytes = skim_cmd()
        .env("SKIM_REWRITTEN_FROM", "cat")
        .arg("--mode=pseudo")
        .arg(&f1)
        .arg(&f2)
        .output()
        .unwrap()
        .stderr;
    let stderr = String::from_utf8_lossy(&stderr_bytes);

    let marker_count = stderr.matches("[skim] transformed view").count();
    assert_eq!(
        marker_count, 1,
        "multi-file transparency marker must appear exactly once; got {marker_count} occurrences in stderr:\n{stderr}"
    );
    // B4 format: "... <class description>: 2/2 files — SKIM_PASSTHROUGH=1 for full output"
    // (old format was "2/2 files not raw bytes")
    //
    // The remedy is `output::ELISION_HINT` via `fidelity::remedy_for`, which says
    // "for full output" — "for raw output" is a wording this marker never had.
    // The class description is deliberately NOT pinned here: it is per-mode
    // (`mode_class_label`) and pseudo's clause is worded to hold across all
    // fifteen languages, so it moves for reasons this test has no stake in.
    // The count and the remedy are what this test owns.
    assert!(
        stderr.contains("2/2 files"),
        "multi-file marker must show 2/2 count; got: {stderr}"
    );
    assert!(
        stderr.contains(": 2/2 files \u{2014} SKIM_PASSTHROUGH=1 for full output"),
        "multi-file marker must close with the count and the canonical remedy; \
         got: {stderr}"
    );
}

// ============================================================================
// Cache hit: marker fires on second read (repeat invocation)
// ============================================================================

/// Cache hit path: the marker must also fire when the result comes from the
/// skim cache (not just on fresh reads). Uses a TypeScript class with a decorator
/// so pseudo mode definitely produces a different view (E1: parameter types preserved).
#[test]
fn test_transparency_marker_fires_on_cache_hit() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("cached.ts");
    // TS pseudo mode strips decorators and declaration annotations → view differs
    // from raw. Parameter types preserved (E1). Sized to clear the 179 B / 43 t
    // hook-origin marker with a +304 B / +59 t margin, on both the cache-miss and
    // the cache-hit read.
    fs::write(&file, PSEUDO_FIXTURE).unwrap();

    let cache_dir = dir.path().join("cache");
    fs::create_dir_all(&cache_dir).unwrap();

    // First run (cache miss): populate the cache.
    skim_cmd()
        .env("SKIM_REWRITTEN_FROM", "cat")
        .env("SKIM_CACHE_DIR", &cache_dir)
        .arg(&file)
        .arg("--mode=pseudo")
        .assert()
        .success();

    // Second run (cache hit): marker must still fire.
    skim_cmd()
        .env("SKIM_REWRITTEN_FROM", "cat")
        .env("SKIM_CACHE_DIR", &cache_dir)
        .arg(&file)
        .arg("--mode=pseudo")
        .assert()
        .success()
        .stderr(predicate::str::contains("[skim] transformed view"));
}
