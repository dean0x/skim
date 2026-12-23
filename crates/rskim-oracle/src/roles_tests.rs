//! Unit tests for `roles.rs` (co-located file, `#[path]`-included).
//!
//! Each oracle language has one fixture and a frozen table: for a name, the
//! lines of its definitions, calls and imports. The tables were written by
//! reading each fixture line against the grammar, not by running the oracle.
//! A fixture line holds the name in a comment or a string, as an argument, as
//! a path segment or inside a longer identifier where the table says it is not
//! a site, so each table also pins what the queries must leave out.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::*;
use crate::structural::tests::{grammar_header_problem, locked_dependency_versions};

/// A name with the lines of its definitions, calls and imports.
type Row = (&'static str, &'static [u32], &'static [u32], &'static [u32]);

/// The rows of `table` that `role_sites` does not give, as messages.
fn mismatches(lang: OracleLang, source: &str, table: &[Row]) -> Vec<String> {
    table
        .iter()
        .filter_map(|&(name, defs, calls, imports)| {
            let expected = RoleSites {
                defs: defs.to_vec(),
                calls: calls.to_vec(),
                imports: imports.to_vec(),
                refs: vec![],
            };
            let mut found =
                role_sites(lang, source, name).unwrap_or_else(|e| panic!("{lang} {name}: {e:#}"));
            found.refs.clear(); // The frozen tables cover only the legacy roles.
            (found != expected)
                .then(|| format!("{lang} {name}: expected {expected:?}, found {found:?}"))
        })
        .collect()
}

fn assert_table(lang: OracleLang, source: &str, table: &[Row]) {
    let wrong = mismatches(lang, source, table);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

fn parses_cleanly(lang: OracleLang, source: &str) -> bool {
    !OracleScratch::new()
        .parse(lang, source)
        .unwrap()
        .root_node()
        .has_error()
}

// ============================================================================
// Fixtures and frozen tables
// ============================================================================

const RUST: &str = "\
use std::fmt::Display;
use crate::view::{render, Panel as Pane};

// render is documented here
struct Panel { width: u32 }
enum Mode { Fast, Slow }
union Bits { raw: u32 }
trait Draw { fn render(&self); }
type Id = u32;
const LIMIT: u32 = 3;
static NAME: &str = \"render\";
mod view { pub fn render() {} }
macro_rules! shout { () => {}; }

fn render() {}
fn run() {
    render();
    view::render();
    panel.render();
    render::<u8>();
    shout!();
    let render = 1;
    apply(render);
    Panel::new();
}
";

const RUST_TABLE: &[Row] = &[
    // Declared as a trait method, a module function and a free function;
    // called bare, through a path, through a field and with a turbofish;
    // imported in a use list. Line 4 (comment), 11 (string), 22 (a binding)
    // and 23 (an argument) are not sites.
    ("render", &[8, 12, 15], &[17, 18, 19, 20], &[2]),
    // A path segment before `::new` is not the callee.
    ("Panel", &[5], &[], &[2]),
    ("Pane", &[], &[], &[2]),
    ("width", &[5], &[], &[]),
    ("Mode", &[6], &[], &[]),
    ("Fast", &[6], &[], &[]),
    ("Bits", &[7], &[], &[]),
    ("raw", &[7], &[], &[]),
    ("Draw", &[8], &[], &[]),
    ("Id", &[9], &[], &[]),
    ("LIMIT", &[10], &[], &[]),
    ("NAME", &[11], &[], &[]),
    ("view", &[12], &[], &[2]),
    ("shout", &[13], &[21], &[]),
    ("new", &[], &[24], &[]),
    ("apply", &[], &[23], &[]),
    ("run", &[16], &[], &[]),
    ("Display", &[], &[], &[1]),
    ("std", &[], &[], &[1]),
    // A longer identifier that contains the name is not the name.
    ("rend", &[], &[], &[]),
];

const PYTHON: &str = "\
import os
from pkg.tools import build as make, Widget

# build is described here
class Widget:
    def build(self):
        return os.build()

def build():
    pass

def main():
    build()
    obj.build()
    w = Widget()
    print(\"build\")
    use(build)
    Widget.build(1)
";

const PYTHON_TABLE: &[Row] = &[
    // A method and a function; bare, attribute and class-qualified calls;
    // the first name of an aliased import. Lines 4, 16 and 17 are not sites.
    ("build", &[6, 9], &[7, 13, 14, 18], &[2]),
    ("make", &[], &[], &[2]),
    // Called as a constructor; the object of `Widget.build` is not a callee.
    ("Widget", &[5], &[15], &[2]),
    ("os", &[], &[], &[1]),
    ("pkg", &[], &[], &[2]),
    ("tools", &[], &[], &[2]),
    ("main", &[12], &[], &[]),
    ("print", &[], &[16], &[]),
    ("use", &[], &[17], &[]),
    ("w", &[], &[], &[]),
    ("obj", &[], &[], &[]),
    ("buil", &[], &[], &[]),
];

/// Parsed with the TypeScript grammar and with the TSX grammar.
const TYPESCRIPT: &str = "\
import { fetchAll, Row } from \"./db\";
import * as util from \"./util\";
export { fetchAll } from \"./db\";
export * from \"./other\";

interface Row { id: number }
type Id = number;
enum Kind { A, B }
abstract class Base { abstract go(): void; }
class Repo extends Base {
  fetchAll(): void {}
  go(): void {}
}
declare function load(): void;
function* gen() {}
const total = 1;
let items = [fetchAll()];
function work() {
  const inner = 1;
  fetchAll();
  repo.fetchAll();
  new Repo();
  new util.Repo();
  load<string>();
  inner;
}
// fetchAll
";

const TYPESCRIPT_TABLE: &[Row] = &[
    // A method name; bare and member calls; an import and a re-export.
    // Line 27 (comment) is not a site.
    ("fetchAll", &[11], &[17, 20, 21], &[1, 3]),
    ("Row", &[6], &[], &[1]),
    ("Id", &[7], &[], &[]),
    ("Kind", &[8], &[], &[]),
    // `extends Base` is a reference.
    ("Base", &[9], &[], &[]),
    // Constructed with `new`, bare and through a namespace.
    ("Repo", &[10], &[22, 23], &[]),
    // Line 9 declares an abstract signature, not a method definition.
    ("go", &[12], &[], &[]),
    // A signature with a type argument call.
    ("load", &[14], &[24], &[]),
    ("gen", &[15], &[], &[]),
    ("total", &[16], &[], &[]),
    ("items", &[17], &[], &[]),
    ("work", &[18], &[], &[]),
    // Inside a function body, a declarator with no function value is not a definition.
    ("inner", &[], &[], &[]),
    ("util", &[], &[], &[2]),
    // Enum members and property signatures are not declaration kinds.
    ("A", &[], &[], &[]),
    ("id", &[], &[], &[]),
    ("fetch", &[], &[], &[]),
];

/// Parsed with the TSX grammar only: JSX is not a call.
const TSX: &str = "\
import { Card } from \"./card\";

function Page() {
  return <Card title=\"Card\" />;
}
const App = () => <Page />;
const x = Card();
// Card
";

const TSX_TABLE: &[Row] = &[
    ("Card", &[], &[7], &[1]),
    ("Page", &[3], &[], &[]),
    ("App", &[6], &[], &[]),
    ("x", &[7], &[], &[]),
    ("title", &[], &[], &[]),
];

const JAVASCRIPT: &str = "\
import fs, { readFile as rf } from \"fs\";
export { rf } from \"./io\";

class Store { load() { return fs.load(); } }
function load() {}
const open = () => load();
var legacy = function () {};
export function save() {
  const local = load();
  new Store();
  fs.open();
}
// load
const text = \"load\";
";

const JAVASCRIPT_TABLE: &[Row] = &[
    // Line 4 declares the method and calls `fs.load`. Lines 13 and 14 are not
    // sites.
    ("load", &[4, 5], &[4, 6, 9], &[]),
    ("open", &[6], &[11], &[]),
    ("legacy", &[7], &[], &[]),
    ("save", &[8], &[], &[]),
    ("Store", &[4], &[10], &[]),
    ("text", &[14], &[], &[]),
    // Inside a function body, a declarator with no function value is not a definition.
    ("local", &[], &[], &[]),
    ("fs", &[], &[], &[1]),
    ("rf", &[], &[], &[1, 2]),
    ("readFile", &[], &[], &[1]),
];

const GO: &str = "\
package main

import (
    \"fmt\"
    str \"strings\"
)

type Server struct{ port int }
type Handler interface{ Serve() }
const Max, Min = 1, 2
var count int

func (s *Server) Serve() {}
func Serve() {}
func main() {
    Serve()
    s.Serve()
    fmt.Println(str.ToUpper(\"x\"))
    go Serve()
    defer s.Serve()
    use(Serve)
}
";

const GO_TABLE: &[Row] = &[
    // A method and a function; bare, selector, `go` and `defer` calls. Line 9
    // is an interface method, and line 21 passes the name as an argument.
    ("Serve", &[13, 14], &[16, 17, 19, 20], &[]),
    ("Server", &[8], &[], &[]),
    ("Handler", &[9], &[], &[]),
    // One `const_spec` declares both names.
    ("Max", &[10], &[], &[]),
    ("Min", &[10], &[], &[]),
    ("count", &[11], &[], &[]),
    ("main", &[15], &[], &[]),
    // An import alias; the operand of `str.ToUpper` is not a callee.
    ("str", &[], &[], &[5]),
    ("Println", &[], &[18], &[]),
    ("ToUpper", &[], &[18], &[]),
    ("use", &[], &[21], &[]),
    // The import path is a string, not an identifier.
    ("fmt", &[], &[], &[]),
    ("port", &[], &[], &[]),
];

/// Every language with its fixture and frozen table.
fn fixtures() -> Vec<(OracleLang, &'static str, &'static [Row])> {
    vec![
        (OracleLang::Rust, RUST, RUST_TABLE),
        (OracleLang::Python, PYTHON, PYTHON_TABLE),
        (OracleLang::TypeScript, TYPESCRIPT, TYPESCRIPT_TABLE),
        (OracleLang::Tsx, TYPESCRIPT, TYPESCRIPT_TABLE),
        (OracleLang::Tsx, TSX, TSX_TABLE),
        (OracleLang::JavaScript, JAVASCRIPT, JAVASCRIPT_TABLE),
        (OracleLang::Go, GO, GO_TABLE),
    ]
}

#[test]
fn every_fixture_parses_without_error_nodes() {
    for (lang, source, _) in fixtures() {
        assert!(
            parses_cleanly(lang, source),
            "{lang} fixture has parse errors"
        );
    }
}

#[test]
fn the_fixtures_cover_every_oracle_language_and_every_role() {
    let langs: BTreeSet<OracleLang> = fixtures().iter().map(|&(lang, ..)| lang).collect();
    assert_eq!(langs, OracleLang::ALL.into_iter().collect());
    for (lang, _, table) in fixtures() {
        let has = |pick: fn(&Row) -> bool| table.iter().any(pick);
        assert!(has(|r| !r.1.is_empty()), "{lang}: no definition row");
        assert!(has(|r| !r.2.is_empty()), "{lang}: no call row");
        assert!(has(|r| !r.3.is_empty()), "{lang}: no import row");
    }
}

#[test]
fn the_role_queries_give_the_frozen_lines_for_rust() {
    assert_table(OracleLang::Rust, RUST, RUST_TABLE);
}

#[test]
fn the_role_queries_give_the_frozen_lines_for_python() {
    assert_table(OracleLang::Python, PYTHON, PYTHON_TABLE);
}

#[test]
fn the_role_queries_give_the_frozen_lines_for_typescript() {
    assert_table(OracleLang::TypeScript, TYPESCRIPT, TYPESCRIPT_TABLE);
}

#[test]
fn the_role_queries_give_the_frozen_lines_for_tsx() {
    assert_table(OracleLang::Tsx, TYPESCRIPT, TYPESCRIPT_TABLE);
    assert_table(OracleLang::Tsx, TSX, TSX_TABLE);
}

#[test]
fn the_role_queries_give_the_frozen_lines_for_javascript() {
    assert_table(OracleLang::JavaScript, JAVASCRIPT, JAVASCRIPT_TABLE);
}

#[test]
fn the_role_queries_give_the_frozen_lines_for_go() {
    assert_table(OracleLang::Go, GO, GO_TABLE);
}

#[test]
fn the_declared_names_are_the_definition_rows_of_the_frozen_tables() {
    for (lang, source, table) in fixtures() {
        let found = definition_names(lang, source).unwrap();
        // Every table row: the lines the name is declared on equal the table's.
        for &(name, defs, ..) in table {
            let lines: Vec<u32> = found
                .iter()
                .filter(|(n, _)| n == name)
                .map(|&(_, line)| line)
                .collect();
            assert_eq!(lines, defs, "{lang} {name}");
        }
        // Every declared name is a name `role_sites` agrees is declared there.
        for (name, line) in &found {
            let sites = role_sites(lang, source, name).unwrap();
            assert!(sites.defs.contains(line), "{lang} {name} line {line}");
        }
    }
}

#[test]
fn a_file_with_no_declaration_declares_no_name() {
    assert!(
        definition_names(OracleLang::Rust, "// nothing\n")
            .unwrap()
            .is_empty()
    );
}
#[test]
fn an_empty_name_is_an_error_not_an_empty_answer() {
    let err = role_sites(OracleLang::Rust, RUST, "").unwrap_err();
    assert!(format!("{err:#}").contains("non-empty name"), "{err:#}");
}

#[test]
fn a_name_in_a_file_with_no_site_gives_empty_lists() {
    assert_eq!(
        role_sites(OracleLang::Rust, "fn other() {}\n", "render").unwrap(),
        RoleSites::default()
    );
}

// ============================================================================
// Site roles and the legacy line projection
// ============================================================================

#[test]
fn refs_exclude_definitions_callees_and_imports_in_every_language() {
    // Hand-read lines: 1 imports ping, 2 defines it, 3 calls it with ping as an argument.
    let fixtures = [
        (
            OracleLang::Rust,
            "use pkg::ping;\nfn ping() {}\nfn run() { ping(ping); }",
            11,
        ),
        (
            OracleLang::Python,
            "from pkg import ping\ndef ping(): pass\nping(ping)",
            0,
        ),
        (
            OracleLang::JavaScript,
            "import { ping } from 'pkg';\nfunction ping() {}\nping(ping);",
            0,
        ),
        (
            OracleLang::TypeScript,
            "import { ping } from 'pkg';\nfunction ping() {}\nping(ping);",
            0,
        ),
        (
            OracleLang::Tsx,
            "import { ping } from 'pkg';\nfunction ping() {}\n<div>{ping(ping)}</div>;",
            6,
        ),
        (
            OracleLang::Go,
            "package main\nimport ping \"pkg\"\nfunc ping() {}\nfunc run() { ping(ping) }",
            13,
        ),
    ];
    for (lang, source, callee_column) in fixtures {
        assert!(parses_cleanly(lang, source), "{lang}");
        let line = if lang == OracleLang::Go { 4 } else { 3 };
        let uses: Vec<_> = role_site_list(lang, source, &["ping"])
            .unwrap()
            .into_iter()
            .filter(|site| matches!(site.role, SiteRole::Call | SiteRole::Ref))
            .map(|site| (site.line, site.column, site.role))
            .collect();
        assert_eq!(
            uses,
            [
                (line, callee_column, SiteRole::Call),
                (line, callee_column + 5, SiteRole::Ref)
            ],
            "{lang}"
        );
        assert_eq!(
            role_sites(lang, source, "ping").unwrap(),
            RoleSites {
                defs: vec![line - 1],
                calls: vec![line],
                imports: vec![line - 2],
                refs: vec![line],
            },
            "{lang}"
        );
    }
}

/// Compare every role at each hand-read site, including roles other than Ref.
fn assert_site_rows(lang: OracleLang, source: &str, expected: &[(&str, u32, usize, SiteRole)]) {
    assert!(parses_cleanly(lang, source), "{lang}");
    let names: Vec<_> = expected.iter().map(|&(name, ..)| name).collect();
    let sites = role_site_list(lang, source, &names).unwrap();
    let found: Vec<_> = sites
        .iter()
        .map(|site| (site.name.as_str(), site.line, site.column, site.role))
        .collect();
    assert_eq!(found, expected, "{lang}");
}

#[test]
fn rust_ref_candidates_include_types_fields_and_shorthand_fields() {
    let source = concat!(
        "struct Panel { width: u32 }\n",
        "impl Panel {\n",
        "    fn run(&self) {\n",
        "        let Panel { width } = self;\n",
        "        let _ = self.width;\n",
        "        self.ping();\n",
        "    }\n",
        "    fn ping(&self) {}\n",
        "}\n",
    );
    assert_site_rows(
        OracleLang::Rust,
        source,
        &[
            ("Panel", 1, 7, SiteRole::Def),
            ("width", 1, 15, SiteRole::Def),
            ("Panel", 2, 5, SiteRole::Ref), // type_identifier
            ("Panel", 4, 12, SiteRole::Ref),
            ("width", 4, 20, SiteRole::Ref), // shorthand_field_identifier
            ("width", 5, 21, SiteRole::Ref), // field_identifier
            ("ping", 6, 13, SiteRole::Call),
            ("ping", 8, 7, SiteRole::Def),
        ],
    );
}

#[test]
fn go_ref_query_has_no_blank_identifier_pattern() {
    let query = include_str!("../queries/roles/ref.go.scm");
    let names = query.lines().flat_map(|line| {
        line.split(';')
            .next()
            .unwrap_or_default()
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
    });
    assert!(
        !names.into_iter().any(|name| name == "blank_identifier"),
        "the Go ref query must not capture blank_identifier; only imports use that node kind"
    );
}

#[test]
fn go_ref_candidates_include_types_fields_and_qualified_packages() {
    let source = concat!(
        "package main\n",
        "import (\n",
        "    _ \"pkg\"\n",
        "    shapes \"example.com/shapes\"\n",
        ")\n",
        "func run(x shapes.Panel) int {\n",
        "    x.ping()\n",
        "    return x.width\n",
        "}\n",
    );
    assert_site_rows(
        OracleLang::Go,
        source,
        &[
            // The pinned grammar only uses blank_identifier as an import name.
            ("_", 3, 4, SiteRole::Import),
            ("shapes", 4, 4, SiteRole::Import),
            ("shapes", 6, 11, SiteRole::Ref), // package_identifier
            ("Panel", 6, 18, SiteRole::Ref),  // type_identifier
            ("ping", 7, 6, SiteRole::Call),
            ("width", 8, 13, SiteRole::Ref), // field_identifier
        ],
    );
}

#[test]
fn js_family_ref_candidates_include_properties_and_labels() {
    let source = concat!(
        "class Widget {\n",
        "    #hidden = 1;\n",
        "    run(obj, short) {\n",
        "        done: { break done; }\n",
        "        obj.ping();\n",
        "        const pick = obj.ping;\n",
        "        return { short, secret: this.#hidden };\n",
        "    }\n",
        "}\n",
    );
    for lang in JS_FAMILY {
        assert_site_rows(
            lang,
            source,
            &[
                ("#hidden", 2, 4, SiteRole::Ref), // private_property_identifier
                ("short", 3, 13, SiteRole::Ref),
                ("done", 4, 8, SiteRole::Ref), // statement_identifier
                ("done", 4, 22, SiteRole::Ref),
                ("ping", 5, 12, SiteRole::Call),
                ("ping", 6, 25, SiteRole::Ref),  // property_identifier
                ("short", 7, 17, SiteRole::Ref), // shorthand_property_identifier
                ("#hidden", 7, 37, SiteRole::Ref),
            ],
        );
    }
}

#[test]
fn typescript_and_tsx_ref_candidates_include_type_identifiers() {
    let source = "function size(panel: Panel) {}\n";
    for lang in [OracleLang::TypeScript, OracleLang::Tsx] {
        assert_site_rows(lang, source, &[("Panel", 1, 21, SiteRole::Ref)]);
    }
}

#[test]
fn site_list_keeps_byte_positions_multiplicity_and_innermost_holders() {
    let source = concat!(
        "use pkg::ping;\n",
        "fn ping() {}\n",
        "fn outer() {\n",
        "    fn inner() {\n",
        "        let _ = \"é\"; ping(ping); ping(ping);\n",
        "    }\n",
        "}\n",
        "fn done() { ping(); }\n",
    );
    let site = |name: &str, role, line, column, holder: Option<(&str, u32, u32)>| RoleSite {
        name: name.into(),
        role,
        line,
        column,
        holder: holder.map(|(name, first_line, last_line)| Holder {
            name: name.into(),
            first_line,
            last_line,
        }),
        macro_argument: false,
    };
    let inner = Some(("inner", 4, 6));
    let sites = role_site_list(OracleLang::Rust, source, &["ping", "pkg", "pin", "ping"]).unwrap();
    assert_eq!(
        sites,
        [
            site("pkg", SiteRole::Import, 1, 4, None),
            site("ping", SiteRole::Import, 1, 9, None),
            site("ping", SiteRole::Def, 2, 3, Some(("ping", 2, 2))),
            site("ping", SiteRole::Call, 5, 22, inner),
            site("ping", SiteRole::Ref, 5, 27, inner),
            site("ping", SiteRole::Call, 5, 34, inner),
            site("ping", SiteRole::Ref, 5, 39, inner),
            site("ping", SiteRole::Call, 8, 12, Some(("done", 8, 8))),
        ]
    );
    assert_eq!(
        role_sites(OracleLang::Rust, source, "ping").unwrap(),
        RoleSites {
            defs: vec![2],
            calls: vec![5, 8],
            imports: vec![1],
            refs: vec![5]
        }
    );
}

#[test]
fn rust_macro_argument_call_is_a_site_but_not_a_legacy_call_line_or_ref() {
    let source = "fn run() { wrap!(ping()); }\n";
    assert_eq!(
        role_site_list(OracleLang::Rust, source, &["ping"]).unwrap(),
        [RoleSite {
            name: "ping".into(),
            role: SiteRole::Call,
            line: 1,
            column: 17,
            holder: Some(Holder {
                name: "run".into(),
                first_line: 1,
                last_line: 1
            }),
            macro_argument: true,
        }]
    );
    assert_call_sites(
        OracleLang::Rust,
        source,
        &[
            ("wrap", 1, 11, Some(("run", 1, 1))),
            ("ping", 1, 17, Some(("run", 1, 1))),
        ],
    );
    assert_eq!(
        role_sites(OracleLang::Rust, source, "ping").unwrap(),
        RoleSites::default()
    );
}

// ============================================================================
// All call sites and their holders
// ============================================================================

type CallRow<'a> = (&'a str, u32, usize, Option<(&'a str, u32, u32)>);

fn assert_call_sites(lang: OracleLang, source: &str, expected: &[CallRow<'_>]) {
    let sites = call_sites(lang, source).unwrap();
    let found: Vec<_> = sites
        .iter()
        .map(|site| {
            let holder = site
                .holder
                .as_ref()
                .map(|h| (h.name.as_str(), h.first_line, h.last_line));
            (site.callee.as_str(), site.line, site.column, holder)
        })
        .collect();
    assert_eq!(found, expected, "{lang}");
}

#[test]
fn rust_impl_method_holds_calls_but_impl_does_not() {
    let source =
        "impl Widget {\n    const X: usize = init();\n    fn run() {\n        next();\n    }\n}\n";
    assert_call_sites(
        OracleLang::Rust,
        source,
        &[("init", 2, 21, None), ("next", 4, 8, Some(("run", 3, 5)))],
    );
}

#[test]
fn rust_nested_function_holds_its_calls_and_the_outer_function_holds_the_rest() {
    let source = concat!(
        "fn outer() {\n",
        "    fn inner() {\n",
        "        step();\n",
        "    }\n",
        "    after();\n",
        "}\n",
    );
    assert_call_sites(
        OracleLang::Rust,
        source,
        &[
            ("step", 3, 8, Some(("inner", 2, 4))),
            ("after", 5, 4, Some(("outer", 1, 6))),
        ],
    );
}

#[test]
fn rust_macro_argument_calls_use_the_enclosing_holder_or_none() {
    let source = concat!(
        "rgtest!(sample, || { if !check() {} });\n",
        "fn trial() {\n",
        "    assert_eq!(check(), 0);\n",
        "    tokens!(fn declare() {}, item, (1), not_call[0]);\n",
        "}\n",
    );
    assert_call_sites(
        OracleLang::Rust,
        source,
        &[
            ("rgtest", 1, 0, None),
            ("check", 1, 25, None),
            ("assert_eq", 3, 4, Some(("trial", 2, 5))),
            ("check", 3, 15, Some(("trial", 2, 5))),
            ("tokens", 4, 4, Some(("trial", 2, 5))),
        ],
    );
    assert!(
        role_sites(OracleLang::Rust, source, "check")
            .unwrap()
            .calls
            .is_empty()
    );
}

#[test]
fn rust_macro_argument_definitions_are_not_calls() {
    let source = concat!(
        "tokens!(struct Record(u8), enum Choice(u8), union Value(u8), ",
        "trait Service(u8), type Alias(u8));\n",
    );
    assert_call_sites(OracleLang::Rust, source, &[("tokens", 1, 0, None)]);
}

#[test]
fn rust_leaf_declarations_leave_calls_to_their_containers() {
    let source = concat!(
        "mod shapes {\n",
        "    const N: usize = len();\n",
        "    type Row = [u8; len()];\n",
        "    struct Board { row: [u8; len()] }\n",
        "    enum Side { West = len() }\n",
        "    fn run() { let x = len(); }\n",
        "}\n",
    );
    assert_call_sites(
        OracleLang::Rust,
        source,
        &[
            ("len", 2, 21, Some(("shapes", 1, 7))),
            ("len", 3, 20, Some(("shapes", 1, 7))),
            ("len", 4, 29, Some(("Board", 4, 4))),
            ("len", 5, 23, Some(("Side", 5, 5))),
            ("len", 6, 23, Some(("run", 6, 6))),
        ],
    );
}

#[test]
fn python_calls_use_the_innermost_holder_and_keep_same_line_sites() {
    let source = concat!(
        "class Widget:\n",
        "    configure()\n",
        "    def run(self):\n",
        "        def nested():\n",
        "            z(a()); a()\n",
        "        done()\n",
        "finish()\n",
    );
    assert_call_sites(
        OracleLang::Python,
        source,
        &[
            ("configure", 2, 4, Some(("Widget", 1, 6))),
            ("z", 5, 12, Some(("nested", 4, 5))),
            ("a", 5, 14, Some(("nested", 4, 5))),
            ("a", 5, 20, Some(("nested", 4, 5))),
            ("done", 6, 8, Some(("run", 3, 6))),
            ("finish", 7, 0, None),
        ],
    );
}

#[test]
fn go_type_specs_and_methods_hold_calls_but_var_and_const_specs_do_not() {
    let source = concat!(
        "package widget\n",
        "type Widget struct { row [size()]byte }\n",
        "const limit = size()\n",
        "var widget = makeWidget()\n",
        "func (w Widget) Run() {\n",
        "    var x = size()\n",
        "    const y = size()\n",
        "    f := func() { use() }\n",
        "}\n",
    );
    assert_call_sites(
        OracleLang::Go,
        source,
        &[
            ("size", 2, 26, Some(("Widget", 2, 2))),
            ("size", 3, 14, None),
            ("makeWidget", 4, 13, None),
            ("size", 6, 12, Some(("Run", 5, 9))),
            ("size", 7, 14, Some(("Run", 5, 9))),
            ("use", 8, 18, Some(("Run", 5, 9))),
        ],
    );
}

#[test]
fn last_holder_line_excludes_a_trailing_newline() {
    // The grammar recovers the missing `}` at column 0 of line 3.
    assert_call_sites(
        OracleLang::Go,
        "func broken() {\n    init()\n",
        &[("init", 2, 4, Some(("broken", 1, 2)))],
    );
}

#[test]
fn holder_last_line_respects_the_exclusive_end_point() {
    let start = Point::new(4, 2);
    assert_eq!(holder_last_line(start, Point::new(7, 0)).unwrap(), 7);
    assert_eq!(holder_last_line(start, Point::new(7, 3)).unwrap(), 8);
}

#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "open holder ranges must nest")]
fn assign_holders_rejects_crossing_ranges() {
    let call = RoleSite {
        name: "step".into(),
        role: SiteRole::Call,
        line: 1,
        column: 2,
        holder: None,
        macro_argument: false,
    };
    let holder = |name: &str| Holder {
        name: name.into(),
        first_line: 1,
        last_line: 1,
    };
    assign_holders(
        &mut [(2..6, call)],
        vec![(0..3, holder("a")), (1..4, holder("b"))],
    );
}

const JS_FAMILY: [OracleLang; 3] = [
    OracleLang::JavaScript,
    OracleLang::Tsx,
    OracleLang::TypeScript,
];

#[test]
fn js_family_direct_function_variables_are_local_definitions() {
    let source = "function outer() {\n\
        const number = 1;\n\
        const arrow = () => {};\n\
        const expression = function () {};\n\
        const generator = function* () {};\n\
        }\n";
    for lang in JS_FAMILY {
        for (name, lines) in [
            ("number", &[][..]),
            ("arrow", &[3][..]),
            ("expression", &[4][..]),
            ("generator", &[5][..]),
        ] {
            assert_eq!(
                role_sites(lang, source, name).unwrap().defs,
                lines,
                "{lang}: {name}"
            );
        }
        assert_eq!(
            file_scope_names(lang, source).unwrap(),
            BTreeSet::from(["outer"]),
            "{lang}"
        );
    }
}

#[test]
fn js_family_local_bindings_with_no_direct_function_value_are_not_definitions() {
    let common = [
        "const f = 1;",
        "const f = useCallback(() => {});",
        "let f; f = () => {};",
        "const { f } = () => {};",
        "const [f] = () => {};",
        "const f = (() => {});",
    ];
    let typed = [
        "const f = (() => {}) as T;",
        "const f = (() => {}) satisfies T;",
        "const f = (() => {})!;",
    ];
    for lang in JS_FAMILY {
        let typed = if lang == OracleLang::JavaScript {
            &[][..]
        } else {
            &typed[..]
        };
        let assertions = if lang == OracleLang::TypeScript {
            &["const f = <T>(() => {});"][..]
        } else {
            &[][..]
        };
        for statement in common.iter().chain(typed).chain(assertions) {
            let source = format!("function outer() {{ if (ready) {{ {statement} }} }}");
            let sites = role_sites(lang, &source, "f").unwrap();
            assert!(
                sites.defs.is_empty(),
                "{lang}: {statement}: {:?}",
                sites.defs
            );
        }
    }
}

#[test]
fn js_family_top_level_arrow_const_holds_calls_but_file_scope_does_not() {
    let source = "const run = () => {\n    start();\n};\nfinish();\n";
    for lang in JS_FAMILY {
        assert_call_sites(
            lang,
            source,
            &[("start", 2, 4, Some(("run", 1, 3))), ("finish", 4, 0, None)],
        );
    }
}

#[test]
fn js_family_top_level_destructured_bindings_do_not_hold_calls() {
    for lang in JS_FAMILY {
        assert_call_sites(
            lang,
            "const { a } = launch();\n",
            &[("launch", 1, 14, None)],
        );
    }
}

#[test]
fn js_family_block_local_variables_never_hold_calls() {
    let source = concat!(
        "function outer() {\n",
        "    function inner() {\n",
        "        const local = task();\n",
        "    }\n",
        "    const helper = () => step();\n",
        "}\n",
        "{\n",
        "    const local = setup();\n",
        "}\n",
    );
    for lang in JS_FAMILY {
        assert_call_sites(
            lang,
            source,
            &[
                ("task", 3, 22, Some(("inner", 2, 4))),
                ("step", 5, 25, Some(("outer", 1, 6))),
                ("setup", 8, 18, None),
            ],
        );
    }
}

#[test]
fn js_family_class_holds_field_calls_and_method_holds_its_calls() {
    let source =
        "class Widget {\n    field = configure();\n    run() {\n        step();\n    }\n}\n";
    for lang in JS_FAMILY {
        assert_call_sites(
            lang,
            source,
            &[
                ("configure", 2, 12, Some(("Widget", 1, 6))),
                ("step", 4, 8, Some(("run", 3, 5))),
            ],
        );
    }
}

#[test]
fn typescript_and_tsx_enums_hold_calls_but_type_aliases_do_not() {
    let source = "type Shape = { [key()]: string };\nenum Flag { Active = enable() }\n";
    for lang in [OracleLang::TypeScript, OracleLang::Tsx] {
        assert_call_sites(
            lang,
            source,
            &[
                ("key", 1, 16, None),
                ("enable", 2, 21, Some(("Flag", 2, 2))),
            ],
        );
    }
}

// ============================================================================
// Registry: compilation, files on disk, grammar identity
// ============================================================================

#[test]
fn every_role_query_compiles_with_the_captures_of_its_role() {
    RoleOracle::new().unwrap();
}

#[test]
fn there_is_one_query_for_each_role_and_language() {
    let keys: BTreeSet<(&str, &str)> = ROLE_QUERIES
        .iter()
        .map(|q| (q.role.file_stem(), q.lang.as_str()))
        .collect();
    assert_eq!(keys.len(), ROLE_QUERIES.len());
    let mut expected = BTreeSet::new();
    for role in ["definition", "call", "holder", "import", "ref"] {
        for lang in OracleLang::ALL {
            expected.insert((role, lang.as_str()));
        }
    }
    for lang in ["javascript", "python", "tsx", "typescript"] {
        expected.insert(("specifier", lang));
    }
    assert_eq!(keys, expected);
}

#[test]
fn python_relative_prefix_is_one_node_for_all_dots() {
    let mut scratch = OracleScratch::new();
    let source = "from ... import x\n";
    let tree = scratch.parse(OracleLang::Python, source).unwrap();
    assert_eq!(
        tree.root_node().to_sexp(),
        "(module (import_from_statement module_name: (relative_import (import_prefix)) name: (dotted_name (identifier))))"
    );
    let statement = tree.root_node().named_child(0).unwrap();
    let prefix = statement
        .child_by_field_name("module_name")
        .unwrap()
        .named_child(0)
        .unwrap();
    assert_eq!(text(prefix, source).unwrap(), "...");
}

#[test]
fn typescript_require_clause_owns_the_source_field() {
    for lang in [OracleLang::TypeScript, OracleLang::Tsx] {
        let source = r#"import x = require("./x");"#;
        let tree = OracleScratch::new().parse(lang, source).unwrap();
        assert_eq!(
            tree.root_node().to_sexp(),
            "(program (import_statement (import_require_clause (identifier) source: (string (string_fragment)))))",
            "{lang}"
        );
    }
}

#[test]
fn type_token_position_in_import_and_export_dumps() {
    for (source, is_inline) in [
        ("import type { X } from './x';", false),
        ("export type { X } from './x';", false),
        ("import { type X } from './x';", true),
        ("export { type X } from './x';", true),
    ] {
        for lang in [
            OracleLang::TypeScript,
            OracleLang::Tsx,
            OracleLang::JavaScript,
        ] {
            let tree = OracleScratch::new().parse(lang, source).unwrap();
            let root = tree.root_node();
            let statement = root.named_child(0).unwrap();
            let direct_type = statement
                .children(&mut statement.walk())
                .any(|node| !node.is_named() && node.kind() == "type");
            let dump = root.to_sexp();
            let is_js = lang == OracleLang::JavaScript;
            assert_eq!(root.has_error(), is_js, "{lang} {source}: {dump}");
            assert_eq!(direct_type, !is_inline && !is_js, "{lang} {source}: {dump}");
            if !is_js && is_inline {
                let clause = if source.starts_with("import") {
                    "import_clause"
                } else {
                    "export_clause"
                };
                let spec = if source.starts_with("import") {
                    "import_specifier"
                } else {
                    "export_specifier"
                };
                let node = statement
                    .descendant_for_byte_range(
                        source.find("type").unwrap(),
                        source.find("type").unwrap() + 4,
                    )
                    .unwrap();
                assert_eq!(node.kind(), "type", "{lang} {source}: {dump}");
                assert_eq!(
                    node.parent().unwrap().kind(),
                    spec,
                    "{lang} {source}: {dump}"
                );
                assert!(dump.contains(clause), "{lang} {source}: {dump}");
            }
        }
    }
}

#[test]
fn specifier_queries_capture_only_static_sources_and_python_module_parts() {
    let common = "import { x } from './import';\nexport { x } from './export';\nexport * as ns from './namespace';\nimport './effect';\nrequire('./call');\nimport('./dynamic');\n";
    let mut expected = vec!["'./import'", "'./export'", "'./namespace'", "'./effect'"];
    assert_eq!(specifier_texts(OracleLang::JavaScript, common), expected);
    let ts = format!("{common}import x = require('./equals');\n");
    expected.push("'./equals'");
    for lang in [OracleLang::TypeScript, OracleLang::Tsx] {
        assert_eq!(specifier_texts(lang, &ts), expected);
    }
    let python = "import a.b as c, d\nfrom ... import x as y, z\nfrom .pkg import *\nfrom __future__ import annotations\n";
    assert_eq!(
        specifier_texts(OracleLang::Python, python),
        ["a.b", "d", "...", "x", "z", ".pkg", "*"]
    );
}

fn specifier_texts(lang: OracleLang, source: &str) -> Vec<&str> {
    let mut captured = Vec::new();
    let mut scratch = OracleScratch::new();
    let tree = scratch.parse(lang, source).unwrap();
    RoleOracle::new()
        .unwrap()
        .visit(
            Role::Specifier,
            lang,
            &mut scratch,
            &tree,
            source,
            |kind, node| {
                assert_eq!(kind, Capture::Specifier);
                captured.push((node.start_byte(), text(node, source)?));
                Ok(())
            },
        )
        .unwrap();
    captured.sort_unstable();
    captured.into_iter().map(|(_, text)| text).collect()
}

#[test]
fn every_scm_file_under_roles_is_registered_and_is_the_file_its_row_names() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("queries/roles");
    let on_disk: BTreeSet<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .filter(|name| name.ends_with(".scm"))
        .collect();
    let registered: BTreeSet<String> = ROLE_QUERIES.iter().map(RoleQuery::file_name).collect();
    assert_eq!(on_disk, registered);
    for q in ROLE_QUERIES {
        let from_disk = std::fs::read_to_string(dir.join(q.file_name())).unwrap();
        assert_eq!(
            from_disk,
            q.source,
            "{} is not the file it names",
            q.file_name()
        );
    }
}

#[test]
fn every_role_query_names_the_grammar_version_cargo_lock_resolves() {
    let locked: BTreeMap<String, String> = locked_dependency_versions();
    let problems: Vec<String> = ROLE_QUERIES
        .iter()
        .map(|q| (q.file_name(), q))
        .chain([("Rust macro arguments".into(), &RUST_MACRO_CALL_QUERY)])
        .filter_map(|(name, q)| {
            grammar_header_problem(q.source, q.lang, &locked)
                .map(|problem| format!("{name}: {problem}"))
        })
        .collect();
    assert!(
        problems.is_empty(),
        "role query grammar headers disagree with Cargo.lock:\n{}",
        problems.join("\n")
    );
}

#[test]
fn a_capture_the_role_does_not_use_is_a_compile_error_not_a_silent_miss() {
    let misspelt = RoleQuery {
        role: Role::Call,
        lang: OracleLang::Rust,
        source: "(call_expression function: (identifier) @calee)",
    };
    let err = RoleOracle::from_queries(&[misspelt]).err().unwrap();
    assert!(format!("{err:#}").contains("@calee"), "{err:#}");
}

#[test]
fn a_query_without_the_capture_its_role_needs_is_a_compile_error() {
    let bare = RoleQuery {
        role: Role::Import,
        lang: OracleLang::Python,
        source: "(import_statement)",
    };
    let err = RoleOracle::from_queries(&[bare]).err().unwrap();
    assert!(format!("{err:#}").contains("no @import capture"), "{err:#}");
}

#[test]
fn a_query_that_does_not_compile_for_its_grammar_is_a_compile_error() {
    let wrong_grammar = RoleQuery {
        role: Role::Definition,
        lang: OracleLang::Python,
        source: "(function_item name: (identifier) @name)",
    };
    assert!(RoleOracle::from_queries(&[wrong_grammar]).is_err());
}

#[test]
fn a_role_and_language_registered_twice_is_a_compile_error() {
    let q = RoleQuery {
        role: Role::Call,
        lang: OracleLang::Go,
        source: "(call_expression function: (identifier) @callee)",
    };
    let err = RoleOracle::from_queries(&[q, q]).err().unwrap();
    assert!(format!("{err:#}").contains("registered twice"), "{err:#}");
}
