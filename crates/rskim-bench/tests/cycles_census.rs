//! Local TP-126 evidence. Read clean pins only. Never run skim, clone or fetch.

mod common;

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

use anyhow::{Context, Result, ensure};
use common::census::{PARSE_CAP, git, run};
use rskim_bench::scoreboard::corpus::CorpusSpec;
use rskim_bench::scoreboard::universe::{GitIsolation, text_universe_with_omissions};
use rskim_oracle::imports::{
    CycleReport, FileImports, ImportEdge, ImportKind, ImportText, MAX_GROUP_NODES, Specifier,
    SpecifierRejection, cycle_groups, extract_specifiers, resolve_specifier,
};
use rskim_oracle::structural::{LangClass, OracleLang, OracleScratch, classify};

type Pairs = BTreeMap<(usize, usize), BTreeSet<&'static str>>;

fn outgoing(
    pairs: &Pairs,
    from: usize,
) -> impl Iterator<Item = (&(usize, usize), &BTreeSet<&'static str>)> {
    pairs.range((from, 0)..=(from, usize::MAX))
}

/// Report the start once; the edge from the last node back to it is implicit.
fn shortest_example(start: usize, pairs: &Pairs) -> Option<Vec<usize>> {
    let mut queue = VecDeque::from([start]);
    let mut prev = BTreeMap::from([(start, start)]);
    // Each pop after the start requires a distinct discovery edge.
    for _ in 0..=pairs.len() {
        let from = queue.pop_front()?;
        for (&(_, to), _) in outgoing(pairs, from) {
            if to == start {
                let mut path = vec![from];
                let mut node = from;
                for _ in 0..prev.len() {
                    if node == start {
                        path.reverse();
                        return Some(path);
                    }
                    node = *prev.get(&node)?;
                    path.push(node);
                }
                return None;
            }
            if let std::collections::btree_map::Entry::Vacant(entry) = prev.entry(to) {
                entry.insert(from);
                queue.push_back(to);
            }
        }
    }
    None
}

/// Diagnose an oracle miss. Never use this check to select a target.
fn above_root(path: &str, text: &ImportText<'_>) -> bool {
    let mut depth = path.bytes().filter(|&b| b == b'/').count();
    match text {
        ImportText::Js(value) if value.starts_with("./") || value.starts_with("../") => {
            for part in value.split('/') {
                match part {
                    "" | "." => {}
                    ".." if depth == 0 => return true,
                    ".." => depth -= 1,
                    _ => depth += 1,
                }
            }
            false
        }
        ImportText::Js(_) => false,
        ImportText::PythonModule(value) | ImportText::PythonPackageMember { prefix: value, .. } => {
            value.len() - value.trim_start_matches('.').len() > depth + 1
        }
    }
}

fn kind_name(kind: ImportKind) -> &'static str {
    match kind {
        ImportKind::Type => "type",
        ImportKind::Value => "value",
        ImportKind::Load => "load",
        ImportKind::TypeChecking => "type_checking",
        ImportKind::Local => "local",
    }
}

fn pair_kinds(edges: &[ImportEdge]) -> Pairs {
    let mut pairs = Pairs::new();
    for edge in edges {
        pairs
            .entry((edge.from, edge.to))
            .or_default()
            .insert(kind_name(edge.kind));
    }
    pairs
}

fn scope(path: &str) -> Option<(OracleLang, &'static str)> {
    match classify(path) {
        LangClass::Oracle(lang @ (OracleLang::TypeScript | OracleLang::Tsx)) => Some((lang, "ts")),
        LangClass::Oracle(lang @ OracleLang::JavaScript) => Some((lang, "js")),
        LangClass::Oracle(lang @ OracleLang::Python) => Some((lang, "python")),
        _ => None,
    }
}

/// Align the public fields so `Specifier` equality compares the private statement offset.
/// This separates statements on one line and groups members across lines.
fn same_statement(left: &Specifier<'_>, right: &Specifier<'_>) -> bool {
    let mut left = left.clone();
    left.line = right.line;
    left.kind = right.kind;
    left.text.clone_from(&right.text);
    left == *right
}

/// Keep universe indexes for first hits, even when that target cannot parse.
/// Remap eligible endpoints to dense IDs only after the hit.
struct Scan<'a> {
    paths: Vec<&'a str>,
    candidates: BTreeMap<&'a str, usize>,
    eligible: Vec<Result<usize, &'static str>>,
    parsed: Vec<(&'a str, usize, FileImports<'a>)>,
}

impl<'a> Scan<'a> {
    fn new(files: BTreeMap<&'a str, Result<&'a str, &'static str>>) -> Self {
        let mut scan = Self {
            paths: Vec::with_capacity(files.len()),
            candidates: BTreeMap::new(),
            eligible: Vec::with_capacity(files.len()),
            parsed: Vec::with_capacity(files.len().min(MAX_GROUP_NODES)),
        };
        let mut scratch = OracleScratch::new();
        for (index, (path, source)) in files.into_iter().enumerate() {
            scan.paths.push(path);
            scan.candidates.insert(path, index);
            let outcome = scope(path)
                .ok_or("out_of_scope")
                .and_then(|(lang, family)| {
                    let text = source?;
                    if text.len() > PARSE_CAP {
                        return Err("parse_cap");
                    }
                    if scan.parsed.len() == MAX_GROUP_NODES {
                        return Err("budget");
                    }
                    match extract_specifiers(lang, &mut scratch, text) {
                        Ok(imports) => {
                            let dense = scan.parsed.len();
                            println!(
                                "DEMAND\t{path:?}\t{family}\t{}\tsyntax_error={}",
                                imports.specifiers.len(),
                                imports.has_syntax_error
                            );
                            scan.parsed.push((path, index, imports));
                            Ok(dense)
                        }
                        Err(error) => {
                            println!("PARSE_FAILURE\t{path:?}\t{error:#?}");
                            Err("parse_failed")
                        }
                    }
                });
            if let Err(reason) = outcome
                && reason != "out_of_scope"
            {
                println!("UNPARSED\t{path:?}\t{reason}");
            }
            scan.eligible.push(outcome);
        }
        scan
    }

    fn first_hit(&self, index: usize, text: &ImportText<'_>) -> Option<usize> {
        resolve_specifier(text, index, &self.paths, &self.candidates)
    }

    /// A package member can hit `__init__.py` directly. Probe the member and
    /// the package separately before the census assigns a fallback credit.
    fn is_package_fallback(&self, index: usize, text: &ImportText<'_>, target: usize) -> bool {
        let ImportText::PythonPackageMember { prefix, name } = text else {
            return false;
        };
        self.first_hit(
            index,
            &ImportText::PythonModule(format!("{prefix}{name}").into()),
        )
        .is_none()
            && self.first_hit(index, &ImportText::PythonModule(prefix.clone())) == Some(target)
    }

    /// Match first hits to oracle rows before eligibility can hide a discrepancy.
    fn account_rows(
        &self,
        index: usize,
        imports: &FileImports<'_>,
        rows: &[ImportEdge],
        reasons: &mut BTreeMap<&'static str, usize>,
    ) -> Result<usize> {
        let path = self.paths.get(index).context("importer outside universe")?;
        let mut emitted = rows.iter();
        let mut last_fallback = None;
        let mut suppressed = 0;
        for spec in &imports.specifiers {
            let reason = match &spec.text {
                Err(SpecifierRejection::Shape) => "Shape",
                Err(SpecifierRejection::Refused) => "Refused",
                Err(SpecifierRejection::Dropped) => "Dropped",
                Ok(text) => match self.first_hit(index, text) {
                    Some(target) => {
                        if self.is_package_fallback(index, text, target) {
                            // Specifiers are in source order. A statement's members
                            // cannot occur after a member of another statement.
                            if last_fallback.is_some_and(|(prev, to)| {
                                to == target && same_statement(prev, spec)
                            }) {
                                suppressed += 1;
                                continue;
                            }
                            last_fallback = Some((spec, target));
                        }
                        let expected = ImportEdge {
                            from: index,
                            to: target,
                            line: spec.line,
                            kind: spec.kind,
                        };
                        let actual = emitted.next();
                        ensure!(
                            actual == Some(&expected),
                            "resolved row mismatch for {path:?}: expected {expected:?}, got {actual:?}"
                        );
                        continue;
                    }
                    None if above_root(path, text) => "above_root",
                    None => "no_target",
                },
            };
            *reasons.entry(reason).or_default() += 1;
        }
        ensure!(emitted.len() == 0, "unexpected resolved rows for {path:?}");
        Ok(suppressed)
    }

    fn edges(&self) -> Result<Vec<ImportEdge>> {
        let mut reasons = BTreeMap::from([
            ("Shape", 0),
            ("Refused", 0),
            ("Dropped", 0),
            ("no_target", 0),
            ("above_root", 0),
        ]);
        let mut ineligible = BTreeMap::<_, usize>::new();
        let mut suppressed = 0;
        let mut edges = Vec::new();
        for (from, &(path, index, ref imports)) in self.parsed.iter().enumerate() {
            let rows = imports.resolve(index, &self.paths, &self.candidates);
            suppressed += self.account_rows(index, imports, &rows, &mut reasons)?;
            for edge in rows {
                match self
                    .eligible
                    .get(edge.to)
                    .context("oracle target outside universe")?
                {
                    Ok(to) => {
                        let python =
                            |path| matches!(classify(path), LangClass::Oracle(OracleLang::Python));
                        ensure!(
                            python(path) == python(self.paths[edge.to]),
                            "cross-family edge from {path:?}"
                        );
                        edges.push(ImportEdge {
                            from,
                            to: *to,
                            ..edge
                        });
                    }
                    Err(reason) => {
                        *ineligible.entry(reason).or_default() += 1;
                        println!(
                            "INELIGIBLE\t{path:?}\t{}\t{:?}\t{reason}",
                            edge.line, self.paths[edge.to]
                        );
                    }
                }
            }
        }
        let total: usize = self
            .parsed
            .iter()
            .map(|(_, _, file)| file.specifiers.len())
            .sum();
        ensure!(
            total
                == edges.len()
                    + suppressed
                    + reasons.values().sum::<usize>()
                    + ineligible.values().sum::<usize>(),
            "unaccounted raw specifier rows"
        );
        println!(
            "ROW_OUTCOMES\t{reasons:?}\tineligible={ineligible:?}\tpackage_fallback_duplicates={suppressed}"
        );
        Ok(edges)
    }
}

fn census(root: &Path, isolation: &GitIsolation, spec: &CorpusSpec) -> Result<()> {
    println!("CORPUS\t{}\t{}", spec.name, spec.commit);
    let tree = git(root, isolation, &["ls-tree", "-rz", &spec.commit])?;
    let mut pinned = BTreeSet::new();
    for entry in tree.split_terminator('\0') {
        let (meta, path) = entry.split_once('\t').context("missing pinned path")?;
        if scope(path).is_some() && meta.split_ascii_whitespace().nth(1) == Some("blob") {
            ensure!(pinned.insert(path), "duplicate pinned path {path:?}");
        }
    }
    let mut left_out = BTreeMap::new();
    let universe = text_universe_with_omissions(root, isolation, |path, reason| {
        println!("LEFT_OUT\t{path:?}\t{reason}");
        left_out.insert(path.to_owned(), reason);
    })?;
    let files: BTreeMap<_, _> = universe
        .files()
        .map(|(path, text)| (path, Ok(text)))
        .chain(
            left_out
                .iter()
                .map(|(path, &reason)| (path.as_str(), Err(reason))),
        )
        .collect();
    let mut counts = BTreeMap::from([("ts", 0), ("js", 0), ("python", 0)]);
    for &path in files.keys() {
        if let Some((_, lang)) = scope(path) {
            ensure!(pinned.remove(path), "untracked scoped path {path:?}");
            *counts.entry(lang).or_default() += 1;
        }
    }
    ensure!(pinned.is_empty(), "no universe outcome for {pinned:?}");
    println!("FILES\t{counts:?}");
    let scan = Scan::new(files);
    let edges = scan.edges()?;
    let report = cycle_groups(scan.parsed.len(), &edges)?;
    print_report(&scan, &edges, &report)?;
    // The four pins have no allowed scoped omissions. Do not freeze a partial result.
    ensure!(
        scan.eligible
            .iter()
            .all(|outcome| matches!(outcome, Ok(_) | Err("out_of_scope"))),
        "unclassified in-scope omissions"
    );
    Ok(())
}

fn print_report(scan: &Scan<'_>, edges: &[ImportEdge], report: &CycleReport) -> Result<()> {
    let path = |node: usize| scan.parsed[node].0;
    let pairs = pair_kinds(edges);
    for (&(from, to), kinds) in &pairs {
        println!("PAIR\t{:?}\t{:?}\t{kinds:?}", path(from), path(to));
    }
    let mut self_pairs = BTreeSet::new();
    for edge in &report.self_edges {
        self_pairs.insert(edge.from);
        println!(
            "SELF\t{:?}\t{}\t{}",
            path(edge.from),
            edge.line,
            kind_name(edge.kind)
        );
    }
    let mut longest = usize::from(!self_pairs.is_empty());
    for group in &report.groups {
        let members = &group.members;
        let members_paths: Vec<_> = members.iter().copied().map(path).collect();
        let internal: Pairs = members
            .iter()
            .flat_map(|&from| outgoing(&pairs, from))
            .filter(|((_, to), _)| members.binary_search(to).is_ok())
            .map(|(&key, kinds)| (key, kinds.clone()))
            .collect();
        let start = *members.first().context("oracle returned empty group")?;
        let example = shortest_example(start, &internal)
            .context("oracle group has no cycle through first member")?;
        longest = longest.max(example.len());
        let example_paths: Vec<_> = example
            .iter()
            .copied()
            .map(path)
            .chain([path(start)])
            .collect();
        println!(
            "GROUP\tmembers={}\tpairs={}\tload_time={}\t{members_paths:?}\texample_edges={}\t{example_paths:?}",
            members.len(),
            internal.len(),
            group.load_time,
            example.len()
        );
        for ((from, to), kinds) in internal {
            println!("GROUP_PAIR\t{:?}\t{:?}\t{kinds:?}", path(from), path(to));
        }
    }
    let mut total = 0;
    let mut max = None;
    for (path, _, file) in &scan.parsed {
        let rows = file.specifiers.len();
        total += rows;
        if max.is_none_or(|(previous, _)| rows > previous) {
            max = Some((rows, path));
        }
    }
    let largest = report
        .groups
        .iter()
        .map(|g| g.members.len())
        .max()
        .unwrap_or_default();
    let load_time = report.groups.iter().filter(|g| g.load_time).count();
    println!(
        "TOTAL\tparsed={}\tspecifier_max={max:?}\tspecifiers={total}\tedges={}\tpairs={}\tgroups={}\tlargest={largest}\tself_imports={}\tself_rows={}\tload_time_groups={load_time}\tlongest_example={longest}",
        scan.parsed.len(),
        edges.len(),
        pairs.len(),
        report.groups.len(),
        self_pairs.len(),
        report.self_edges.len()
    );
    Ok(())
}

#[test]
#[ignore = "local census; requires four clean scoreboard pins"]
fn cycles_census() -> Result<()> {
    run(Path::new(env!("CARGO_MANIFEST_DIR")), census)
}

#[test]
fn example_prefers_shortest_cycle_then_sorted_neighbours() {
    let pairs = [(0, 3), (3, 1), (0, 2), (2, 0), (0, 1), (1, 0)]
        .into_iter()
        .map(|pair| (pair, BTreeSet::new()))
        .collect();
    assert_eq!(shortest_example(0, &pairs), Some(vec![0, 1]));
    assert_eq!(shortest_example(3, &pairs), Some(vec![3, 1, 0]));
}

#[test]
fn example_counts_a_self_edge_as_one() {
    let pairs = [(0, 0), (0, 1), (1, 0)]
        .into_iter()
        .map(|pair| (pair, BTreeSet::new()))
        .collect();
    assert_eq!(shortest_example(0, &pairs), Some(vec![0]));
}

#[test]
fn root_escape_counts_relative_steps_in_both_families() {
    assert!(above_root("a/b.ts", &ImportText::Js("./../..//x")));
    assert!(!above_root("a/b.ts", &ImportText::Js("../x/../y")));
    assert!(!above_root("a/b.ts", &ImportText::Js("pkg/../../x")));
    assert!(above_root(
        "a/b.py",
        &ImportText::PythonModule("...c".into())
    ));
    assert!(!above_root(
        "a/b.py",
        &ImportText::PythonModule("..c".into())
    ));
    assert!(above_root(
        "b.py",
        &ImportText::PythonPackageMember {
            prefix: "..".into(),
            name: "c".into()
        },
    ));
}

#[test]
fn duplicate_edge_rows_preserve_all_pair_kinds() {
    let edges = [ImportKind::Type, ImportKind::Value, ImportKind::Value].map(|kind| ImportEdge {
        from: 0,
        to: 1,
        line: 1,
        kind,
    });
    assert_eq!(
        pair_kinds(&edges),
        BTreeMap::from([((0, 1), BTreeSet::from(["type", "value"]))])
    );
}

fn package_scan(source: &str) -> Scan<'_> {
    Scan::new(BTreeMap::from([
        ("pkg/__init__.py", Ok("")),
        ("pkg/main.py", Ok(source)),
    ]))
}

#[test]
fn counts_one_package_fallback_duplicate_in_one_statement() -> Result<()> {
    let scan = package_scan("from . import (attr,\n    other)\n");
    let (_, index, imports) = &scan.parsed[1];
    let rows = imports.resolve(*index, &scan.paths, &scan.candidates);
    let duplicates = scan.account_rows(*index, imports, &rows, &mut BTreeMap::new())?;
    assert_eq!(duplicates, 1);
    Ok(())
}

#[test]
fn counts_no_package_fallback_duplicates_across_statements() -> Result<()> {
    let scan = package_scan("from . import attr; from . import other\n");
    let (_, index, imports) = &scan.parsed[1];
    let rows = imports.resolve(*index, &scan.paths, &scan.candidates);
    let duplicates = scan.account_rows(*index, imports, &rows, &mut BTreeMap::new())?;
    assert_eq!(duplicates, 0);
    Ok(())
}

#[test]
fn rejects_a_missing_direct_row_to_the_same_package() {
    let scan = package_scan("from . import (attr,\n    __init__,\n    other)\n");
    let (_, index, imports) = &scan.parsed[1];
    let mut rows = imports.resolve(*index, &scan.paths, &scan.candidates);
    assert_eq!(rows.len(), 2);
    rows.retain(|row| row.line != 2);
    let outcome = scan.account_rows(*index, imports, &rows, &mut BTreeMap::new());
    assert!(outcome.is_err(), "missing direct row passed: {outcome:?}");
}

#[test]
fn first_hit_on_ineligible_path_never_falls_through_to_swap() -> Result<()> {
    let scan = Scan::new(BTreeMap::from([
        ("a.js", Err("symlink")),
        ("a.ts", Ok("import './b';")),
        ("b.ts", Ok("import './a.js';")),
    ]));
    let edges = scan.edges()?;
    assert_eq!(
        edges,
        [ImportEdge {
            from: 0,
            to: 1,
            line: 1,
            kind: ImportKind::Value
        }]
    );
    Ok(())
}
