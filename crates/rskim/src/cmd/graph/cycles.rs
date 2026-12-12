//! Resolve static imports and find cycles without I/O. See "Resolver rules"
//! in the #659 plan and cmd-graph knowledge base.

use std::collections::{BTreeMap, BTreeSet};

use super::super::search::roles::SpecifierKind;
use super::build::{Family, Graph, ImportTarget};

/// The index in this table is the compact vertex ID. The build sorts by native
/// bytes before it assigns IDs. A directory segment without exact text is None.
pub(super) struct Vertex<'a> {
    pub(super) candidate: usize,
    pub(super) family: Family,
    pub(super) directory: Vec<Option<&'a str>>,
}

/// A pair can carry both eager and deferred forms. Keep one bit for each.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Kinds(u8);

impl Kinds {
    const ORDER: [SpecifierKind; 5] = [
        SpecifierKind::Value,
        SpecifierKind::Type,
        SpecifierKind::Load,
        SpecifierKind::TypeChecking,
        SpecifierKind::Local,
    ];

    /// Use the same order for every pair and group, independent of source order.
    pub(super) fn iter(self) -> impl Iterator<Item = SpecifierKind> {
        Self::ORDER
            .into_iter()
            .filter(move |&kind| self.0 & Self::from_kind(kind).0 != 0)
    }

    /// Make the bit mapping explicit so a change to the enum order cannot alter it.
    pub(super) const fn from_kind(kind: SpecifierKind) -> Self {
        Self(
            1 << match kind {
                SpecifierKind::Value => 0,
                SpecifierKind::Type => 1,
                SpecifierKind::Load => 2,
                SpecifierKind::TypeChecking => 3,
                SpecifierKind::Local => 4,
            },
        )
    }

    /// Only eager edges participate in the second group pass.
    fn is_load_time(self) -> bool {
        self.iter()
            .any(|kind| matches!(kind, SpecifierKind::Value | SpecifierKind::Load))
    }
}

/// Endpoints keep the original indices for the shared output owner.
#[derive(Debug, Eq, PartialEq)]
pub(super) struct Pair {
    pub(super) from: usize,
    pub(super) to: usize,
    pub(super) kinds: Kinds,
}

/// One cyclic component. The example omits the repeated start; its length is
/// the edge count. Members and pairs use byte order of the original names.
#[derive(Debug, Eq, PartialEq)]
pub(super) struct CycleGroup {
    pub(super) members: Vec<usize>,
    pub(super) pairs: Vec<Pair>,
    pub(super) example: Vec<usize>,
    pub(super) kinds: Kinds,
    pub(super) load_time: bool,
}

/// Counters cover the whole graph, not just the pairs inside cyclic groups.
#[derive(Debug, Default, Eq, PartialEq)]
pub(super) struct CycleCounts {
    pub(super) resolved: usize,
    pub(super) unresolved: usize,
    pub(super) refused: usize,
    pub(super) dropped: usize,
    pub(super) target_not_parsed: usize,
    pub(super) pairs: usize,
    pub(super) vertices: usize,
}

/// Keep singleton cycles apart from groups with two or more members.
#[derive(Debug, Default, Eq, PartialEq)]
pub(super) struct CycleReport {
    pub(super) groups: Vec<CycleGroup>,
    pub(super) self_imports: Vec<CycleGroup>,
    pub(super) counts: CycleCounts,
}

type Adjacency = BTreeMap<u32, Vec<u32>>;
type Candidates = BTreeMap<String, usize>;

const SCRIPT_EXTENSIONS: &[&str] = &[
    ".ts", ".tsx", ".d.ts", ".js", ".jsx", ".mts", ".cts", ".mjs", ".cjs",
];

/// Only probe listed spellings. The flag marks a successful package fallback,
/// which the caller charges just once per statement.
fn resolve(
    target: &ImportTarget,
    importer: u32,
    vertices: &[Vertex<'_>],
    candidates: &Candidates,
) -> (Option<usize>, bool) {
    let Some(vertex) = vertices.get(importer as usize) else {
        return (None, false);
    };
    let directory = &vertex.directory;
    match target {
        ImportTarget::Js(name) => (resolve_script(name.as_str(), directory, candidates), false),
        ImportTarget::PythonModule { dots, name } => (
            resolve_python(*dots, name.as_str(), directory, candidates, false).0,
            false,
        ),
        ImportTarget::PythonMember { dots, name } => {
            resolve_python(*dots, name.as_str(), directory, candidates, true)
        }
    }
}

/// Produce text only if every remaining segment has an exact representation.
pub(super) fn slash_text<'a>(
    segments: impl IntoIterator<Item = Option<&'a str>>,
) -> Option<String> {
    let mut text = String::new();
    for segment in segments {
        if !text.is_empty() {
            text.push('/');
        }
        text.push_str(segment?);
    }
    Some(text)
}

/// A parent step at the root stops the probe, rather than changing its meaning.
fn resolve_script(
    text: &str,
    directory: &[Option<&str>],
    candidates: &Candidates,
) -> Option<usize> {
    if !text.starts_with("./") && !text.starts_with("../") {
        return None;
    }
    let mut stack = directory.to_vec();
    for part in text.split('/') {
        match part {
            "" | "." => (),
            ".." => {
                stack.pop()?;
            }
            _ => stack.push(Some(part)),
        }
    }
    let mut base = slash_text(stack)?;
    if let Some((stem, extension)) = base.rsplit_once('.') {
        if SCRIPT_EXTENSIONS
            .iter()
            .any(|suffix| suffix.strip_prefix('.') == Some(extension))
            && let Some(&literal) = candidates.get(base.as_str())
        {
            return Some(literal);
        }
        let swaps: &[&str] = match extension {
            "js" => &[".ts", ".tsx"],
            "jsx" => &[".tsx"],
            "mjs" => &[".mts"],
            "cjs" => &[".cts"],
            _ => &[],
        };
        if !swaps.is_empty()
            && let Some(hit) = probe_suffixes(&mut stem.to_owned(), swaps, candidates)
        {
            return Some(hit);
        }
    }
    if !base.is_empty() {
        if let Some(hit) = probe_suffixes(&mut base, SCRIPT_EXTENSIONS, candidates) {
            return Some(hit);
        }
        base.push('/');
    }
    base.push_str("index");
    probe_suffixes(&mut base, SCRIPT_EXTENSIONS, candidates)
}

/// Reuse the same text buffer for the probes of a stem.
fn probe_suffixes(base: &mut String, suffixes: &[&str], candidates: &Candidates) -> Option<usize> {
    let len = base.len();
    for suffix in suffixes {
        base.push_str(suffix);
        let hit = candidates.get(base.as_str()).copied();
        base.truncate(len);
        if hit.is_some() {
            return hit;
        }
    }
    None
}

/// Relative levels never use src/. Package members can fall back to their own
/// package, but explicit modules never add implicit parent edges.
fn resolve_python(
    dots: u32,
    name: &str,
    directory: &[Option<&str>],
    candidates: &Candidates,
    member: bool,
) -> (Option<usize>, bool) {
    if dots == 0 {
        if name.is_empty() || member {
            return (None, false);
        }
        let module = name.replace('.', "/");
        let mut src = format!("src/{module}");
        let mut root = module;
        for extension in [".py", ".pyi"] {
            let hit = probe_python_module(&mut root, extension, candidates)
                .or_else(|| probe_python_module(&mut src, extension, candidates));
            if hit.is_some() {
                return (hit, false);
            }
        }
        return (None, false);
    }
    let Some(mut base) = directory
        .len()
        .checked_sub(dots as usize - 1)
        .and_then(|keep| slash_text(directory[..keep].iter().copied()))
    else {
        return (None, false);
    };
    let package_len = base.len();
    if !name.is_empty() {
        if !base.is_empty() {
            base.push('/');
        }
        base.push_str(&name.replace('.', "/"));
        let hit = probe_python_module(&mut base, ".py", candidates)
            .or_else(|| probe_python_module(&mut base, ".pyi", candidates));
        if hit.is_some() || !member {
            return (hit, false);
        }
    }
    base.truncate(package_len);
    if !base.is_empty() {
        base.push('/');
    }
    base.push_str("__init__");
    let hit = probe_suffixes(&mut base, &[".py", ".pyi"], candidates);
    (hit, member && hit.is_some())
}

/// Prefer a module file to a package at the same extension.
fn probe_python_module(
    base: &mut String,
    extension: &str,
    candidates: &Candidates,
) -> Option<usize> {
    probe_suffixes(base, &[extension], candidates).or_else(|| {
        let len = base.len();
        base.push_str("/__init__");
        let hit = probe_suffixes(base, &[extension], candidates);
        base.truncate(len);
        hit
    })
}

/// Tarjan keeps unfinished DFS frames and active vertices separate. The frame
/// owns the low link; the mark stores the immutable discovery order.
struct Frame<'a> {
    vertex: u32,
    edges: std::slice::Iter<'a, u32>,
    visit: usize,
    low: usize,
    stack_index: usize,
}

#[derive(Clone, Copy)]
struct Mark {
    visit: usize,
    active: bool,
}

/// Discover a vertex once. A target with no adjacency entry is a sink.
fn discover<'a>(
    vertex: u32,
    graph: &'a Adjacency,
    marks: &mut BTreeMap<u32, Mark>,
    active: &mut Vec<u32>,
) -> Frame<'a> {
    let visit = marks.len();
    marks.insert(
        vertex,
        Mark {
            visit,
            active: true,
        },
    );
    let stack_index = active.len();
    active.push(vertex);
    Frame {
        vertex,
        edges: graph.get(&vertex).map_or(&[][..], Vec::as_slice).iter(),
        visit,
        low: visit,
        stack_index,
    }
}

/// Return cyclic SCCs only. The call stack does not depend on graph depth.
fn strong_groups(graph: &Adjacency) -> Vec<Vec<u32>> {
    let mut marks = BTreeMap::<u32, Mark>::new();
    let mut active = Vec::new();
    let mut frames = Vec::new();
    let mut groups = Vec::new();
    let edge_count: usize = graph.values().map(Vec::len).sum();
    // Visit each edge and finish each vertex once. An unlisted sink costs
    // one finish step and must be the target of at least one edge.
    let mut steps = 0..graph.len() + 2 * edge_count;
    for &root in graph.keys() {
        if marks.contains_key(&root) {
            continue;
        }
        frames.push(discover(root, graph, &mut marks, &mut active));
        for _ in steps.by_ref() {
            let Some(frame) = frames.last_mut() else {
                break;
            };
            if let Some(&next) = frame.edges.next() {
                match marks.get(&next) {
                    None => frames.push(discover(next, graph, &mut marks, &mut active)),
                    Some(mark) if mark.active => frame.low = frame.low.min(mark.visit),
                    Some(_) => (),
                }
            } else if let Some(done) = frames.pop() {
                if done.low == done.visit {
                    let members = &active[done.stack_index..];
                    if members.len() > 1
                        || graph
                            .get(&done.vertex)
                            .is_some_and(|edges| edges.contains(&done.vertex))
                    {
                        groups.push(members.to_vec());
                    }
                    for member in active.drain(done.stack_index..) {
                        if let Some(mark) = marks.get_mut(&member) {
                            mark.active = false;
                        }
                    }
                }
                if let Some(parent) = frames.last_mut() {
                    parent.low = parent.low.min(done.low);
                } else {
                    break;
                }
            }
        }
        debug_assert!(frames.is_empty());
    }
    groups
}

/// Charge accepted rows before pair deduplication. Do not try a later spelling
/// when the first match has no eligible endpoint.
fn resolve_pairs(
    graph: &Graph,
    vertices: &[Vertex<'_>],
    candidates: &Candidates,
) -> (BTreeMap<(u32, u32), Kinds>, CycleCounts) {
    // The vertex budget fits in u32 and the IDs are dense.
    let ids: BTreeMap<_, _> = vertices
        .iter()
        .enumerate()
        .map(|(id, vertex)| (vertex.candidate, id as u32))
        .collect();
    let mut pairs = BTreeMap::<_, Kinds>::new();
    let mut fallbacks = BTreeSet::new();
    let mut counts = CycleCounts {
        unresolved: graph.unresolved_specifier_shapes,
        refused: graph.refused_specifiers,
        dropped: graph.long_specifiers,
        vertices: vertices.len(),
        ..CycleCounts::default()
    };
    for site in &graph.imports {
        debug_assert!(site.line > 0);
        let Some(&from) = ids.get(&site.file) else {
            continue;
        };
        let (target, fallback) = resolve(&site.target, from, vertices, candidates);
        let Some(target) = target else {
            counts.unresolved += 1;
            continue;
        };
        if fallback && !fallbacks.insert((site.file, site.statement_byte)) {
            continue;
        }
        let Some(&to) = ids
            .get(&target)
            .filter(|&&to| vertices[from as usize].family == vertices[to as usize].family)
        else {
            counts.target_not_parsed += 1;
            continue;
        };
        counts.resolved += 1;
        pairs.entry((from, to)).or_default().0 |= Kinds::from_kind(site.kind).0;
    }
    counts.pairs = pairs.len();
    (pairs, counts)
}

/// Build neighbors in vertex order from the sorted pair keys.
fn adjacency(pairs: &BTreeMap<(u32, u32), Kinds>, load_time: bool) -> Adjacency {
    let mut neighbors = Adjacency::new();
    for (&(from, to), &kinds) in pairs {
        if !load_time || kinds.is_load_time() {
            neighbors.entry(from).or_default().push(to);
        }
    }
    neighbors
}

/// BFS visits one group in linear time. First discovery fixes the shortest
/// prefix to a vertex, with ties decided by the order of its neighbors.
fn example(
    start: u32,
    size: usize,
    neighbors: &[&[u32]],
    groups: &[Option<usize>],
    previous: &mut [Option<u32>],
) -> Vec<u32> {
    let mut queue = Vec::with_capacity(size);
    queue.push(start);
    previous[start as usize] = Some(start);
    for position in 0..size {
        let Some(&from) = queue.get(position) else {
            break;
        };
        for &to in neighbors[from as usize] {
            if to == start {
                return example_prefix(start, from, size, previous);
            }
            if groups[to as usize] == groups[start as usize] && previous[to as usize].is_none() {
                previous[to as usize] = Some(from);
                queue.push(to);
            }
        }
    }
    // Each reported group has a cycle through its first member.
    debug_assert!(false, "cyclic group has no example");
    Vec::new()
}

/// The predecessor chain gives each vertex once, without the closing repeat.
fn example_prefix(start: u32, end: u32, size: usize, previous: &[Option<u32>]) -> Vec<u32> {
    let mut route = Vec::new();
    let mut vertex = end;
    for _ in 0..size {
        route.push(vertex);
        if vertex == start {
            break;
        }
        let Some(parent) = previous[vertex as usize] else {
            break;
        };
        vertex = parent;
    }
    route.reverse();
    route
}

/// Keep sort order in vertex space and convert to original indices only at
/// the report boundary. The second pass marks a group even if the eager cycle
/// includes neither the first member nor the selected example.
pub(super) fn analyze(
    graph: &Graph,
    vertices: &[Vertex<'_>],
    candidates: &Candidates,
) -> CycleReport {
    let (pairs, counts) = resolve_pairs(graph, vertices, candidates);
    let all_edges = adjacency(&pairs, false);
    let mut groups = strong_groups(&all_edges);
    for members in &mut groups {
        members.sort_unstable();
    }
    groups.sort_unstable_by_key(|members| members[0]);
    let mut group_ids = vec![None; vertices.len()];
    for (id, members) in groups.iter().enumerate() {
        for &member in members {
            group_ids[member as usize] = Some(id);
        }
    }
    let mut load_time = vec![false; groups.len()];
    for members in strong_groups(&adjacency(&pairs, true)) {
        if let Some(id) = group_ids[members[0] as usize] {
            load_time[id] = true;
        }
    }
    let neighbors: Vec<_> = (0..vertices.len() as u32)
        .map(|vertex| all_edges.get(&vertex).map_or(&[][..], Vec::as_slice))
        .collect();
    let mut previous = vec![None; vertices.len()];
    let candidate = |vertex: u32| vertices[vertex as usize].candidate;
    let mut found: Vec<_> = groups
        .into_iter()
        .enumerate()
        .map(|(id, members)| CycleGroup {
            example: example(
                members[0],
                members.len(),
                &neighbors,
                &group_ids,
                &mut previous,
            )
            .into_iter()
            .map(candidate)
            .collect(),
            members: members.into_iter().map(candidate).collect(),
            pairs: Vec::new(),
            kinds: Kinds::default(),
            load_time: load_time[id],
        })
        .collect();
    for ((from, to), kinds) in pairs {
        if let Some(id) = group_ids[from as usize].filter(|id| Some(*id) == group_ids[to as usize])
        {
            found[id].kinds.0 |= kinds.0;
            found[id].pairs.push(Pair {
                from: candidate(from),
                to: candidate(to),
                kinds,
            });
        }
    }
    let (self_imports, groups) = found
        .into_iter()
        .partition(|group| group.members.len() == 1);
    CycleReport {
        groups,
        self_imports,
        counts,
    }
}

#[cfg(test)]
#[path = "cycles_tests.rs"]
mod tests;
