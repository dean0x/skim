//! Independent import resolver for issue #659, PR D, "Resolver rules".
//!
//! The caller supplies the file universe and its parse status. The oracle
//! does not consult the filesystem, environment, or skim's implementation.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use tree_sitter::Node;

use crate::roles::{text, visit_specifier_nodes};
use crate::structural::{OracleLang, OracleScratch, first_line};

const MAX_JS_SPECIFIER_BYTES: usize = 256;
const JS_EXTENSIONS: &[&str] = &[
    ".ts", ".tsx", ".d.ts", ".js", ".jsx", ".mts", ".cts", ".mjs", ".cjs",
];

/// The kind of a static import or re-export.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportKind {
    Type,
    Value,
    Load,
    TypeChecking,
    Local,
}

impl ImportKind {
    #[must_use]
    pub fn is_load_time(self) -> bool {
        matches!(self, Self::Value | Self::Load)
    }
}

/// Text and context needed for path probes. None of the variants decodes escapes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportText<'s> {
    Js(&'s str),
    /// An absolute or relative module, or just dots for a package wildcard.
    PythonModule(Cow<'s, str>),
    /// One name in `from . import name` (any positive number of dots).
    PythonPackageMember {
        prefix: Cow<'s, str>,
        name: Cow<'s, str>,
    },
}

/// Why the oracle cannot use a captured specifier for path probes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpecifierRejection {
    /// Not a plain, non-empty module literal.
    Shape,
    /// Contains a forbidden character or starts with `/`.
    Refused,
    /// Exceeds the TS/JS byte limit.
    Dropped,
}

/// One import site in the file, in source order. `line` is 1-based.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Specifier<'s> {
    pub line: u32,
    pub kind: ImportKind,
    pub text: Result<ImportText<'s>, SpecifierRejection>,
    statement_start: usize,
}

/// A reusable result of one parse and one specifier query for a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileImports<'s> {
    pub specifiers: Vec<Specifier<'s>>,
    pub has_syntax_error: bool,
}

/// One resolved edge (including its source line and statement kind).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImportEdge {
    pub from: usize,
    pub to: usize,
    pub line: u32,
    pub kind: ImportKind,
}

impl FileImports<'_> {
    /// Resolve the report without a new parse. Suppress duplicate package
    /// fallbacks from the same Python statement, not from separate statements.
    /// Use the same path contracts as [`resolve_specifier`]. If `candidates`
    /// includes unparsed files, check endpoint eligibility before grouping.
    #[must_use]
    pub fn resolve(
        &self,
        importer: usize,
        paths: &[&str],
        candidates: &BTreeMap<&str, usize>,
    ) -> Vec<ImportEdge> {
        let mut fallbacks = BTreeSet::new();
        let Some(&path) = paths.get(importer) else {
            return Vec::new();
        };
        self.specifiers
            .iter()
            .filter_map(|spec| {
                let (to, fallback) = resolve(spec.text.as_ref().ok()?, path, candidates)?;
                if fallback && !fallbacks.insert(spec.statement_start) {
                    return None;
                }
                Some(ImportEdge {
                    from: importer,
                    to,
                    line: spec.line,
                    kind: spec.kind,
                })
            })
            .collect()
    }
}

/// Read the static specifiers from one file. TS, TSX, JS and Python only.
///
/// # Errors
///
/// An unsupported grammar, parser or query failure, or a capture bound hit.
#[must_use = "check for a parse or query error"]
pub fn extract_specifiers<'s>(
    lang: OracleLang,
    scratch: &mut OracleScratch,
    source: &'s str,
) -> anyhow::Result<FileImports<'s>> {
    anyhow::ensure!(
        matches!(
            lang,
            OracleLang::JavaScript | OracleLang::TypeScript | OracleLang::Tsx | OracleLang::Python
        ),
        "no specifier query for {lang}"
    );
    let tree = scratch.parse(lang, source)?;
    let node_bound = tree.root_node().descendant_count();
    let mut captures = Vec::new();
    let mut remaining = node_bound;
    visit_specifier_nodes(lang, scratch, &tree, source, |node| {
        // Each query captures a node at most once. This cap also fails closed
        // if a future query duplicates too many captures.
        remaining = remaining
            .checked_sub(1)
            .ok_or_else(|| anyhow::anyhow!("specifier capture bound for {lang}"))?;
        let site = if lang == OracleLang::Python {
            python_specifier(node, source, node_bound)?
        } else {
            Some(js_specifier(node, source)?)
        };
        if let Some(site) = site {
            captures.push((node.start_byte(), site));
        }
        Ok(())
    })?;
    captures.sort_by_key(|(byte, _)| *byte);
    Ok(FileImports {
        specifiers: captures.into_iter().map(|(_, site)| site).collect(),
        has_syntax_error: tree.root_node().has_error(),
    })
}

fn js_specifier<'s>(node: Node<'_>, source: &'s str) -> anyhow::Result<Specifier<'s>> {
    let Some(parent) = node.parent() else {
        anyhow::bail!("specifier lacks a parent")
    };
    let statement = if parent.kind() == "import_require_clause" {
        parent
            .parent()
            .ok_or_else(|| anyhow::anyhow!("require clause lacks an import statement"))?
    } else {
        parent
    };
    let direct_type = statement
        .children(&mut statement.walk())
        .any(|child| !child.is_named() && child.kind() == "type");
    let value = match node.named_child(0) {
        Some(fragment)
            if !node.has_error()
                && node.named_child_count() == 1
                && fragment.kind() == "string_fragment" =>
        {
            let value = text(fragment, source)?;
            check_js_text(value).map(|()| ImportText::Js(value))
        }
        // An embedded NUL can split the fragment into multiple nodes.
        _ if text(node, source)?.chars().any(char::is_control) => Err(SpecifierRejection::Refused),
        _ => Err(SpecifierRejection::Shape),
    };
    Ok(Specifier {
        line: first_line(node)?,
        kind: if direct_type {
            ImportKind::Type
        } else {
            ImportKind::Value
        },
        text: value,
        statement_start: statement.start_byte(),
    })
}

fn check_js_text(value: &str) -> Result<(), SpecifierRejection> {
    if value.starts_with('/') || value.contains(['\\', ':']) || value.chars().any(char::is_control)
    {
        return Err(SpecifierRejection::Refused);
    }
    if value.len() > MAX_JS_SPECIFIER_BYTES {
        return Err(SpecifierRejection::Dropped);
    }
    if value.is_empty() || value.split('&').skip(1).any(html_reference_body) {
        return Err(SpecifierRejection::Shape);
    }
    Ok(())
}

/// The entity spelling in the pinned JS grammar. A module string has no
/// JSX context, so the grammar can leave this spelling in a plain fragment.
fn html_reference_body(after_ampersand: &str) -> bool {
    let Some((body, _)) = after_ampersand.split_once(';') else {
        return false;
    };
    if let Some(number) = body.strip_prefix('#') {
        if let Some(hex) = number.strip_prefix(['x', 'X']) {
            return (1..=6).contains(&hex.len()) && hex.bytes().all(|b| b.is_ascii_hexdigit());
        }
        return (1..=5).contains(&number.len()) && number.bytes().all(|b| b.is_ascii_digit());
    }
    (1..=30).contains(&body.len()) && body.bytes().all(|b| b.is_ascii_alphabetic())
}

fn python_specifier<'s>(
    node: Node<'_>,
    source: &'s str,
    node_bound: usize,
) -> anyhow::Result<Option<Specifier<'s>>> {
    let Some(parent) = node.parent() else {
        anyhow::bail!("specifier lacks a parent")
    };
    let statement = if parent.kind() == "aliased_import" {
        parent
            .parent()
            .ok_or_else(|| anyhow::anyhow!("aliased import lacks a statement"))?
    } else {
        parent
    };
    let value = if statement.kind() == "import_statement" {
        python_name(node, source)?.map(ImportText::PythonModule)
    } else {
        let module = statement
            .child_by_field_name("module_name")
            .ok_or_else(|| anyhow::anyhow!("from import lacks a module field"))?;
        let prefix = module
            .named_child(0)
            .filter(|_| module.kind() == "relative_import");
        let dotted = module.kind() == "relative_import" && module.named_child(1).is_none();
        if dotted {
            if node == module {
                return Ok(None);
            }
            let prefix = python_prefix(prefix, source)?;
            if node.kind() == "wildcard_import" {
                prefix.map(ImportText::PythonModule)
            } else {
                prefix
                    .zip(python_name(node, source)?)
                    .map(|(prefix, name)| ImportText::PythonPackageMember { prefix, name })
            }
        } else {
            // Named and wildcard imports from an explicit module add no
            // extra dependency for the imported names.
            if node != module {
                return Ok(None);
            }
            let name = if let Some(prefix) = prefix {
                let base = python_prefix(Some(prefix), source)?;
                let tail = module
                    .named_child(1)
                    .map(|child| python_name(child, source))
                    .transpose()?
                    .flatten();
                if let (Some(base), Some(tail)) = (base, tail) {
                    let raw = text(module, source)?;
                    if raw.len() == base.len() + tail.len()
                        && raw.starts_with(base.as_ref())
                        && raw.ends_with(tail.as_ref())
                    {
                        Some(Cow::Borrowed(raw))
                    } else {
                        Some(Cow::Owned(format!("{base}{tail}")))
                    }
                } else {
                    None
                }
            } else {
                python_name(module, source)?
            };
            if name.as_deref() == Some("__future__") {
                return Ok(None);
            }
            name.map(ImportText::PythonModule)
        }
    };
    Ok(Some(Specifier {
        line: first_line(node)?,
        kind: python_kind(statement, source, node_bound)?,
        text: value.ok_or(SpecifierRejection::Shape),
        statement_start: statement.start_byte(),
    }))
}

/// Read grammar tokens rather than treating whitespace around a Python dot
/// as part of the file name. Borrow the common, already normalized spelling.
fn python_name<'s>(node: Node<'_>, source: &'s str) -> anyhow::Result<Option<Cow<'s, str>>> {
    if node.kind() != "dotted_name" || node.has_error() || node.is_missing() {
        return Ok(None);
    }
    let raw = text(node, source)?;
    if !raw.chars().any(|ch| ch == '\\' || ch.is_whitespace()) {
        return Ok(Some(Cow::Borrowed(raw)));
    }
    let names = node
        .named_children(&mut node.walk())
        .filter(|part| part.kind() == "identifier")
        .map(|part| text(part, source))
        .collect::<anyhow::Result<Vec<_>>>()?;
    Ok(Some(Cow::Owned(names.join("."))))
}

fn python_prefix<'s>(
    prefix: Option<Node<'_>>,
    source: &'s str,
) -> anyhow::Result<Option<Cow<'s, str>>> {
    let Some(prefix) =
        prefix.filter(|prefix| prefix.kind() == "import_prefix" && !prefix.has_error())
    else {
        return Ok(None);
    };
    let raw = text(prefix, source)?;
    let dots = prefix
        .children(&mut prefix.walk())
        .filter(|part| part.kind() == "." && !part.is_missing())
        .count();
    if dots == 0 {
        return Ok(None);
    }
    Ok(Some(if raw.len() == dots {
        Cow::Borrowed(raw)
    } else {
        Cow::Owned(".".repeat(dots))
    }))
}

fn python_kind(mut child: Node<'_>, source: &str, node_bound: usize) -> anyhow::Result<ImportKind> {
    let mut kind = ImportKind::Load;
    for _ in 0..node_bound {
        let Some(parent) = child.parent() else {
            return Ok(kind);
        };
        match parent.kind() {
            "function_definition" if parent.child_by_field_name("body") == Some(child) => {
                return Ok(ImportKind::Local);
            }
            "if_statement" if parent.child_by_field_name("consequence") == Some(child) => {
                if let Some(test) = parent.child_by_field_name("condition")
                    && is_type_checking(test, source)?
                {
                    kind = ImportKind::TypeChecking;
                }
            }
            _ => {}
        }
        child = parent;
    }
    anyhow::bail!("specifier ancestry exceeds the tree node count")
}

fn is_type_checking(test: Node<'_>, source: &str) -> anyhow::Result<bool> {
    let name = match test.kind() {
        "identifier" => Some(test),
        "attribute"
            if test
                .child_by_field_name("object")
                .is_some_and(|obj| obj.kind() == "identifier") =>
        {
            test.child_by_field_name("attribute")
        }
        _ => None,
    };
    Ok(name.map(|name| text(name, source)).transpose()? == Some("TYPE_CHECKING"))
}

/// Probe a prebuilt path map for the first target. `paths[importer]` is the
/// importer's path; map keys are normalized, root-relative `/`-joined paths
/// with only normal components. Do not pass OS path strings.
#[must_use]
pub fn resolve_specifier(
    specifier: &ImportText<'_>,
    importer: usize,
    paths: &[&str],
    candidates: &BTreeMap<&str, usize>,
) -> Option<usize> {
    resolve(specifier, paths.get(importer)?, candidates).map(|(target, _)| target)
}

/// The bool identifies a Python package fallback, not a direct probe.
fn resolve(
    specifier: &ImportText<'_>,
    path: &str,
    candidates: &BTreeMap<&str, usize>,
) -> Option<(usize, bool)> {
    let folder = path.rsplit_once('/').map_or("", |(folder, _)| folder);
    match specifier {
        ImportText::Js(value) => {
            resolve_js(value, folder, candidates).map(|target| (target, false))
        }
        ImportText::PythonModule(name) => {
            let (base, module, absolute) = python_base(name, folder)?;
            let target = if module.is_empty() {
                probe_package(&base, candidates)
            } else {
                probe_module(&child_path(&base, &module), absolute, candidates)
            }?;
            Some((target, false))
        }
        ImportText::PythonPackageMember { prefix, name } => {
            let (base, module, absolute) = python_base(prefix, folder)?;
            if absolute || !module.is_empty() || name.is_empty() {
                return None;
            }
            let member = child_path(&base, &python_module_path(name)?);
            probe_module(&member, false, candidates)
                .map(|target| (target, false))
                .or_else(|| probe_package(&base, candidates).map(|target| (target, true)))
        }
    }
}

fn resolve_js(value: &str, folder: &str, candidates: &BTreeMap<&str, usize>) -> Option<usize> {
    check_js_text(value).ok()?;
    if !value.starts_with("./") && !value.starts_with("../") {
        return None;
    }
    let mut parts: Vec<_> = folder.split('/').filter(|part| !part.is_empty()).collect();
    for part in value.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    let path = parts.join("/");
    if JS_EXTENSIONS.iter().any(|ext| path.ends_with(ext))
        && let Some(&target) = candidates.get(path.as_str())
    {
        return Some(target);
    }
    let (stem, swaps): (&str, &[&str]) = match path.rsplit_once('.') {
        Some((stem, "js")) => (stem, &[".ts", ".tsx"]),
        Some((stem, "jsx")) => (stem, &[".tsx"]),
        Some((stem, "mjs")) => (stem, &[".mts"]),
        Some((stem, "cjs")) => (stem, &[".cts"]),
        _ => ("", &[]),
    };
    probe_suffixes(stem, swaps, candidates)
        .or_else(|| probe_suffixes(&path, JS_EXTENSIONS, candidates))
        .or_else(|| probe_suffixes(&child_path(&path, "index"), JS_EXTENSIONS, candidates))
}

fn python_base(name: &str, folder: &str) -> Option<(String, String, bool)> {
    let module = name.trim_start_matches('.');
    let dots = name.len() - module.len();
    let mut parts: Vec<_> = folder.split('/').filter(|part| !part.is_empty()).collect();
    if dots == 0 {
        return (!module.is_empty()).then_some((String::new(), python_module_path(module)?, true));
    }
    parts.truncate(parts.len().checked_sub(dots - 1)?);
    let module = if module.is_empty() {
        String::new()
    } else {
        python_module_path(module)?
    };
    Some((parts.join("/"), module, false))
}

fn python_module_path(name: &str) -> Option<String> {
    if name.split('.').any(|part| {
        part.is_empty()
            || part.contains(['/', '\\', ':'])
            || part.chars().any(|ch| ch.is_control() || ch.is_whitespace())
    }) {
        return None;
    }
    Some(name.replace('.', "/"))
}

fn probe_module(path: &str, absolute: bool, candidates: &BTreeMap<&str, usize>) -> Option<usize> {
    // The four explicit .py probes precede their .pyi counterparts.
    let package = child_path(path, "__init__");
    let src_path = absolute.then(|| child_path("src", path));
    let src_package = absolute.then(|| child_path("src", &package));
    [".py", ".pyi"].into_iter().find_map(|ext| {
        [
            Some(path),
            Some(package.as_str()),
            src_path.as_deref(),
            src_package.as_deref(),
        ]
        .into_iter()
        .flatten()
        .find_map(|stem| candidates.get(format!("{stem}{ext}").as_str()).copied())
    })
}

fn probe_package(path: &str, candidates: &BTreeMap<&str, usize>) -> Option<usize> {
    probe_suffixes(&child_path(path, "__init__"), &[".py", ".pyi"], candidates)
}

fn probe_suffixes(
    path: &str,
    suffixes: &[&str],
    candidates: &BTreeMap<&str, usize>,
) -> Option<usize> {
    suffixes
        .iter()
        .find_map(|suffix| candidates.get(format!("{path}{suffix}").as_str()).copied())
}

fn child_path(parent: &str, child: &str) -> String {
    if parent.is_empty() {
        child.to_owned()
    } else {
        format!("{parent}/{child}")
    }
}

/// Independent copy of `GRAPH_PARSE_BUDGET_FILES` in `rskim`'s graph build.
pub const MAX_GROUP_NODES: usize = 2_048;

/// One strongly connected group of at least two files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CycleGroup {
    /// File indexes in ascending order.
    pub members: Vec<usize>,
    /// A cycle of load-time edges exists somewhere inside this group.
    pub load_time: bool,
}

/// All groups in order of first member, plus every self-edge in input order.
/// Self-edges are listed even when their file is also in a group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CycleReport {
    pub groups: Vec<CycleGroup>,
    pub self_edges: Vec<ImportEdge>,
}

/// Find cycles with two iterative Kosaraju passes: first all edges, then
/// load-time edges alone. Pass only edges with two parsed, eligible endpoints.
/// Use dense file indexes in `0..node_count`.
///
/// # Errors
/// The number of nodes is above [`MAX_GROUP_NODES`], or an endpoint is out of
/// range. A traversal bound violation also returns an error, not a partial list.
#[must_use = "check for a graph bound or invalid endpoint"]
pub fn cycle_groups(node_count: usize, edges: &[ImportEdge]) -> anyhow::Result<CycleReport> {
    anyhow::ensure!(
        node_count <= MAX_GROUP_NODES,
        "cycles oracle got {node_count} nodes (limit {MAX_GROUP_NODES})"
    );
    let mut self_edges = Vec::new();
    let mut live = vec![false; node_count];
    for &edge in edges {
        anyhow::ensure!(
            edge.from < node_count && edge.to < node_count,
            "cycles oracle endpoint outside 0..{node_count}: {} -> {}",
            edge.from,
            edge.to
        );
        if edge.from == edge.to {
            self_edges.push(edge);
            live[edge.from] |= edge.kind.is_load_time();
        }
    }
    let mut components = kosaraju(node_count, edges.iter())?;
    if !components.is_empty() {
        for members in kosaraju(
            node_count,
            edges.iter().filter(|edge| edge.kind.is_load_time()),
        )? {
            for member in members {
                live[member] = true;
            }
        }
    }
    components.sort_unstable();
    let groups = components
        .into_iter()
        .map(|members| {
            let load_time = members.iter().any(|&node| live[node]);
            CycleGroup { members, load_time }
        })
        .collect();
    Ok(CycleReport { groups, self_edges })
}

fn kosaraju<'a>(
    node_count: usize,
    edges: impl Iterator<Item = &'a ImportEdge>,
) -> anyhow::Result<Vec<Vec<usize>>> {
    let mut outgoing = vec![BTreeSet::new(); node_count];
    let mut incoming = vec![BTreeSet::new(); node_count];
    let mut links = 0;
    for edge in edges.filter(|edge| edge.from != edge.to) {
        if outgoing[edge.from].insert(edge.to) {
            incoming[edge.to].insert(edge.from);
            links += 1;
        }
    }
    let order = finish_order(&outgoing, node_count + links)?;
    let mut assigned = vec![false; node_count];
    let mut stack = Vec::with_capacity(node_count);
    let mut groups = Vec::new();
    for root in order.into_iter().rev() {
        if assigned[root] {
            continue;
        }
        let mut members = Vec::new();
        assigned[root] = true;
        stack.push(root);
        for _ in 0..node_count {
            let Some(node) = stack.pop() else { break };
            members.push(node);
            for &parent in &incoming[node] {
                if !assigned[parent] {
                    assigned[parent] = true;
                    stack.push(parent);
                }
            }
        }
        anyhow::ensure!(
            stack.is_empty(),
            "cycles oracle reverse traversal exceeded node bound"
        );
        if members.len() > 1 {
            members.sort_unstable();
            groups.push(members);
        }
    }
    Ok(groups)
}

/// Postorder on the original graph. Each step advances one outgoing link
/// or finishes one node. Keep unfinished DFS frames on the heap.
fn finish_order(outgoing: &[BTreeSet<usize>], step_bound: usize) -> anyhow::Result<Vec<usize>> {
    let nodes = outgoing.len();
    let mut seen = vec![false; nodes];
    let mut order = Vec::with_capacity(nodes);
    let mut stack = Vec::with_capacity(nodes);
    for root in 0..nodes {
        if seen[root] {
            continue;
        }
        seen[root] = true;
        stack.push((root, outgoing[root].iter()));
        for _ in 0..step_bound {
            let Some((node, next)) = stack.last_mut() else {
                break;
            };
            if let Some(&target) = next.next() {
                if !seen[target] {
                    seen[target] = true;
                    stack.push((target, outgoing[target].iter()));
                }
            } else {
                order.push(*node);
                stack.pop();
            }
        }
        anyhow::ensure!(
            stack.is_empty(),
            "cycles oracle forward traversal exceeded node and link bound"
        );
    }
    Ok(order)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)] // Test assertions.
#[path = "imports_tests.rs"]
mod tests;
