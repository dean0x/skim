//! Walk the reverse call graph one hop at a time. The graph bounds the input
//! key and edge sets; the walk bounds the subset that it visits.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use super::args::MAX_DEPTH;
use super::build::{Edge, Graph, Holder, Key, Name, Namespace, TargetFile};
use super::seeds::SeedSet;
use crate::cmd::search::args::UsageError;

const MAX_NAMES_PER_HOP: usize = 8_192;
const MAX_NODES_VISITED: usize = 16_384;
const MAX_EDGES_WALKED: usize = 32_768;

#[derive(Clone, Copy)]
pub(super) struct Limits {
    pub(super) names_per_hop: usize,
    pub(super) nodes: usize,
    pub(super) edges: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            names_per_hop: MAX_NAMES_PER_HOP,
            nodes: MAX_NODES_VISITED,
            edges: MAX_EDGES_WALKED,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct WalkedEdge<'a> {
    pub(super) key: &'a Key,
    pub(super) edge: &'a Edge,
    /// A local assignment applies only if the selected hop stays in its file.
    pub(super) definition: Option<u32>,
    pub(super) back_edge: bool,
}

#[derive(Default)]
pub(super) struct Hop<'a> {
    pub(super) edges: Vec<WalkedEdge<'a>>,
    pub(super) names_expanded: usize,
    pub(super) names_not_expanded: usize,
    pub(super) back_edges: usize,
    pub(super) hidden_names: usize,
    pub(super) hidden_nodes: usize,
    pub(super) hidden_edges: usize,
    pub(super) hidden_long_holders: usize,
}

impl Hop<'_> {
    pub(super) fn hidden(&self) -> usize {
        self.hidden_names + self.hidden_nodes + self.hidden_edges + self.hidden_long_holders
    }
}

pub(super) struct Walk<'a> {
    pub(super) hops: Vec<Hop<'a>>,
    pub(super) nodes_visited: usize,
    pub(super) edges_walked: usize,
    pub(super) seeds: SeedSet,
    pub(super) expanded_names: BTreeSet<Name>,
}

impl Walk<'_> {
    pub(super) fn cut(&self) -> bool {
        self.hops
            .iter()
            .any(|hop| hop.names_not_expanded > 0 || hop.hidden() > 0)
    }
}

/// A candidate index identifies the path. File-scope edges have no holder node.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Node<'a> {
    pub(super) file: usize,
    pub(super) name: &'a Name,
    pub(super) first_line: u32,
}

impl<'a> Node<'a> {
    pub(super) fn of(file: usize, holder: &'a Holder) -> Self {
        Self {
            file,
            name: &holder.name,
            first_line: holder.first_line,
        }
    }
}

#[derive(PartialEq, Eq)]
enum KeyVisit {
    Expanded,
    ExpandedOutsideTarget(usize),
    Skipped,
}

#[derive(Clone, Copy)]
enum Sites {
    All,
    OutsideTarget(usize),
    TargetOnly(usize),
}

type Frontier = BTreeMap<Key, Sites>;

impl Sites {
    fn includes(self, file: usize) -> bool {
        match self {
            Self::All => true,
            Self::OutsideTarget(target) => file != target,
            Self::TargetOnly(target) => file == target,
        }
    }
}

#[derive(Default)]
struct Visited<'a> {
    nodes: BTreeSet<Node<'a>>,
    keys: BTreeMap<Key, KeyVisit>,
    edges: usize,
}

/// Seed every matching family and namespace. Include keys with only long-holder
/// edges so an empty visible result does not hide a cut.
pub(super) fn callers<'a>(
    graph: &'a Graph,
    seed: &str,
    depth: usize,
    limits: Limits,
) -> Result<Walk<'a>, UsageError> {
    Ok(walk_layers(
        graph,
        SeedSet::from_query(seed)?,
        depth,
        limits,
        |_| false,
    ))
}

pub(super) fn impact(graph: &Graph, seeds: SeedSet, depth: usize, limits: Limits) -> Walk<'_> {
    walk_layers(graph, seeds, depth, limits, |_| false)
}

fn seed_frontier(graph: &Graph, seeds: &SeedSet, target: Option<TargetFile>) -> Frontier {
    let scope = target.map_or(Sites::All, |file| Sites::OutsideTarget(file.index));
    // Only keys with an eligible site spend the hop-one name budget.
    graph
        .edges
        .iter()
        .chain(&graph.uses)
        .filter(|(key, edges)| {
            seeds.contains(key.name.as_str())
                && target.is_none_or(|file| {
                    key.family == file.family && edges.iter().any(|edge| scope.includes(edge.file))
                })
        })
        .map(|(key, _)| key)
        .chain(
            graph
                .long_holders
                .keys()
                .chain(graph.long_use_holders.keys())
                .filter(|key| {
                    seeds.contains(key.name.as_str())
                        && target.is_none_or(|file| key.family == file.family)
                }),
        )
        .map(|key| (key.clone(), scope))
        .collect()
}

fn walk_layers<'a>(
    graph: &'a Graph,
    seeds: SeedSet,
    depth: usize,
    limits: Limits,
    stop: impl Fn(&Hop<'_>) -> bool,
) -> Walk<'a> {
    let target = graph.target.as_ref().map(|status| status.file);
    let mut frontier = seed_frontier(graph, &seeds, target);
    let mut visited = Visited::default();
    let mut hops = Vec::new();
    for layer in 0..depth {
        if frontier.is_empty() {
            break;
        }
        let (mut hop, next) = walk_hop(
            graph,
            frontier,
            &mut visited,
            limits,
            layer == 0,
            layer + 1 < depth,
        );
        if let Some(previous) = hops.last() {
            keep_local_joins(&mut hop, previous);
        }
        let done = stop(&hop);
        hops.push(hop);
        if done {
            break;
        }
        frontier = next;
    }
    Walk {
        hops,
        nodes_visited: visited.nodes.len(),
        edges_walked: visited.edges,
        seeds,
        expanded_names: visited
            .keys
            .into_iter()
            .filter(|(_, state)| *state != KeyVisit::Skipped)
            .map(|(key, _)| key.name)
            .collect(),
    }
}

/// After the seed hop, a key represents the callable holders in the prior
/// layer. A declaration of that name elsewhere cannot support an assignment.
fn keep_local_joins(hop: &mut Hop<'_>, previous: &Hop<'_>) {
    if hop.edges.iter().all(|site| site.definition.is_none()) {
        return;
    }
    let holders: BTreeSet<_> = previous
        .edges
        .iter()
        .filter_map(|site| {
            let holder = site.edge.holder.as_ref()?;
            holder.callable.then_some((site.edge.file, &holder.name))
        })
        .collect();
    for site in &mut hop.edges {
        if !holders.contains(&(site.edge.file, &site.key.name)) {
            site.definition = None;
        }
    }
}

/// Twice the largest chain count in the pinned path run (16).
pub(super) const MAX_CHAINS_COUNTED: usize = 32;

pub(super) struct PathWalk<'a> {
    pub(super) walk: Walk<'a>,
    pub(super) chain: Option<Chain<'a>>,
}

pub(super) struct Chain<'a> {
    pub(super) edges: Vec<WalkedEdge<'a>>,
    pub(super) name_only: bool,
    pub(super) other_chains: usize,
    pub(super) other_chains_capped: bool,
}

/// Stop after the first layer with a visible caller named `from`. Keep the
/// whole layer, including its cuts, for the count and completeness check.
pub(super) fn path<'a>(
    graph: &'a Graph,
    paths: &[&Path],
    from: &str,
    to: &str,
    limits: Limits,
) -> Result<PathWalk<'a>, UsageError> {
    path_with_depth(graph, paths, from, to, MAX_DEPTH, limits)
}

fn path_with_depth<'a>(
    graph: &'a Graph,
    paths: &[&Path],
    from: &str,
    to: &str,
    depth: usize,
    limits: Limits,
) -> Result<PathWalk<'a>, UsageError> {
    let walk = walk_layers(graph, SeedSet::from_query(to)?, depth, limits, |hop| {
        hop.edges.iter().any(|site| holder_is(site.edge, from))
    });
    let chain = select_chain(&walk.hops, paths, from);
    Ok(PathWalk { walk, chain })
}

fn holder_is(edge: &Edge, name: &str) -> bool {
    edge.holder
        .as_ref()
        .is_some_and(|holder| holder.name.as_str() == name)
}

fn callable_key(key: &Key, holder: &Holder) -> Option<Key> {
    holder.callable.then(|| Key {
        family: key.family,
        namespace: Namespace::Function,
        name: holder.name.clone(),
    })
}

#[derive(Clone, Copy)]
struct Route<'a> {
    first: WalkedEdge<'a>,
    count: usize,
}

type Routes<'a> = BTreeMap<Key, Route<'a>>;

impl<'a> Route<'a> {
    fn through(site: WalkedEdge<'a>, previous: Option<&Routes<'a>>) -> Option<Self> {
        // Seed keys count once. Every later callee entered the frontier from
        // a retained callable edge in the preceding layer.
        let count = match previous {
            None => 1,
            Some(routes) => routes.get(site.key)?.count,
        };
        Some(Self { first: site, count })
    }

    fn merge(self, other: Self, paths: &[&Path], lower: &[Routes<'a>]) -> Self {
        let first = if positions(other.first, paths, lower)
            .cmp(positions(self.first, paths, lower))
            .is_lt()
        {
            other.first
        } else {
            self.first
        };
        Self {
            first,
            // The extra value distinguishes an exact count at the cap from
            // a lower bound. It does not count as a hidden edge.
            count: self
                .count
                .saturating_add(other.count)
                .min(MAX_CHAINS_COUNTED + 1),
        }
    }
}

/// Compare from the A end. If two calls are on the same line, compare
/// their chosen suffixes before breaking a tie by the existing walk order.
fn positions<'p, 'a>(
    first: WalkedEdge<'a>,
    paths: &'p [&Path],
    lower: &'p [Routes<'a>],
) -> impl Iterator<Item = (&'p Path, u32)> {
    let suffix = lower.iter().rev().scan(first.key, |key, routes| {
        let next = routes.get(*key)?.first;
        *key = next.key;
        Some(next)
    });
    std::iter::once(first)
        .chain(suffix)
        .map(|site| (paths[site.edge.file], site.edge.line))
}

fn select_chain<'a>(hops: &[Hop<'a>], paths: &[&Path], from: &str) -> Option<Chain<'a>> {
    let (last, lower) = hops.split_last()?;
    let mut starts = last
        .edges
        .iter()
        .copied()
        .filter(|site| holder_is(site.edge, from));
    let first_site = starts.next()?;

    // Sum counts by callable key, one layer at a time. Keep the first edge
    // for each key so reconstruction never enumerates the other chains.
    let mut layers: Vec<Routes<'a>> = Vec::with_capacity(lower.len());
    for hop in lower {
        let mut routes = Routes::new();
        for &site in &hop.edges {
            let Some(caller) = site
                .edge
                .holder
                .as_ref()
                .and_then(|holder| callable_key(site.key, holder))
            else {
                continue;
            };
            let route = Route::through(site, layers.last())?;
            routes
                .entry(caller)
                .and_modify(|best| *best = best.merge(route, paths, &layers))
                .or_insert(route);
        }
        layers.push(routes);
    }

    let mut first = Route::through(first_site, layers.last())?;
    for site in starts {
        first = first.merge(Route::through(site, layers.last())?, paths, &layers);
    }
    let count = first.count;
    let mut edges = Vec::with_capacity(hops.len());
    let mut site = first.first;
    for routes in layers.iter().rev() {
        let next = routes.get(site.key)?.first;
        if site.edge.file != next.edge.file {
            site.definition = None;
        }
        edges.push(site);
        site = next;
    }
    edges.push(site);
    Some(Chain {
        name_only: edges.iter().any(|site| site.definition.is_none()),
        edges,
        other_chains: count.min(MAX_CHAINS_COUNTED) - 1,
        other_chains_capped: count > MAX_CHAINS_COUNTED,
    })
}

/// Each key belongs to its first hop only, even if the name bound hides it.
/// Charge long-holder edges first so the hidden counters never overlap.
fn walk_hop<'a>(
    graph: &'a Graph,
    frontier: Frontier,
    visited: &mut Visited<'a>,
    limits: Limits,
    first: bool,
    can_expand: bool,
) -> (Hop<'a>, Frontier) {
    let mut hop = Hop::default();
    let mut next = Frontier::new();
    visited
        .keys
        .extend(frontier.iter().enumerate().map(|(n, (key, scope))| {
            let state = if n >= limits.names_per_hop {
                KeyVisit::Skipped
            } else if let Sites::OutsideTarget(target) = *scope
                && (graph.target_long_holders.contains_key(key)
                    || graph
                        .edges
                        .get(key)
                        .is_some_and(|edges| edges.iter().any(|edge| edge.file == target)))
            {
                KeyVisit::ExpandedOutsideTarget(target)
            } else {
                KeyVisit::Expanded
            };
            (key.clone(), state)
        }));
    hop.names_expanded = frontier.len().min(limits.names_per_hop);
    hop.names_not_expanded = frontier.len() - hop.names_expanded;
    // Spend the hop-one budget on calls first, across all families and namespaces.
    // A reference or import must not hide a call that callers would keep.
    let roles = [
        (&graph.edges, &graph.long_holders),
        (&graph.uses, &graph.long_use_holders),
    ];
    for (sites, long_holders) in roles.into_iter().take(1 + usize::from(first)) {
        for (n, (key, &scope)) in frontier.iter().enumerate() {
            if !matches!(scope, Sites::TargetOnly(_)) {
                hop.hidden_long_holders += long_holders.get(key).copied().unwrap_or(0);
            }
            if !first {
                hop.hidden_long_holders += graph.target_long_holders.get(key).copied().unwrap_or(0);
            }
            let Some((key, edges)) = sites.get_key_value(key) else {
                continue;
            };
            let eligible = edges.iter().filter(|edge| scope.includes(edge.file));
            let count = if matches!(scope, Sites::All) {
                edges.len()
            } else {
                eligible.clone().count()
            };
            if n >= limits.names_per_hop {
                hop.hidden_names += count;
                continue;
            }
            let take = count.min(limits.edges - visited.edges);
            hop.hidden_edges += count - take;
            visited.edges += take;
            for edge in eligible.take(take) {
                visit_edge(
                    &mut hop,
                    &mut next,
                    visited,
                    limits.nodes,
                    can_expand,
                    key,
                    edge,
                );
            }
        }
    }
    (hop, next)
}

fn visit_edge<'a>(
    hop: &mut Hop<'a>,
    next: &mut Frontier,
    visited: &mut Visited<'a>,
    node_limit: usize,
    can_expand: bool,
    key: &'a Key,
    edge: &'a Edge,
) {
    let mut back_edge = false;
    if let Some(holder) = &edge.holder {
        let node = Node::of(edge.file, holder);
        if visited.nodes.len() < node_limit {
            visited.nodes.insert(node);
        } else if !visited.nodes.contains(&node) {
            hop.hidden_nodes += 1;
            return;
        }
        if let Some(caller) = callable_key(key, holder) {
            // An edge to a callable key in this or an earlier layer goes
            // back to an expansion already made by the walk.
            let state = visited.keys.get(&caller);
            back_edge = state == Some(&KeyVisit::Expanded);
            if can_expand {
                match state {
                    None => {
                        next.insert(caller, Sites::All);
                    }
                    Some(KeyVisit::ExpandedOutsideTarget(target)) => {
                        next.insert(caller, Sites::TargetOnly(*target));
                    }
                    _ => {}
                }
            }
        }
    }
    hop.back_edges += usize::from(back_edge);
    hop.edges.push(WalkedEdge {
        key,
        edge,
        definition: edge.definition,
        back_edge,
    });
}

#[cfg(test)]
#[path = "walk_tests.rs"]
mod tests;
