//! Render calls, paths and uses without changing the walk or its coverage verdict.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::Path;

use serde_json::{Value, json};

use super::args::{CallerFlags, ImpactFlags, MAX_DEPTH, PathFlags};
use super::build::{Edge, EdgeRole, Family, Graph, Key, Namespace, Stamp};
use super::complete::Check;
use super::read::UsageRead;
use super::walk::{Chain, Node, Walk, WalkedEdge};
use crate::cmd::search::rank::{FilePrior, file_prior};
use crate::cmd::search::scan::LINE_WIDTH_CAP;
use crate::cmd::search::universe::{LeftOutCounts, Read};
use crate::output::{
    MAX_STDOUT_CHARS, counted_form, elision_marker_with_remedy, escape_text, quote_path, shown_text,
};

const PAGE_REMEDY: &str = "use --limit and --offset to page the edges";
const CHAIN_REMEDY: &str = "run callers on each hop";
// A byte can become at most four display characters. Include the clip suffix.
const MAX_USAGE_CHARS: usize = 4 * LINE_WIDTH_CAP + "…[+4294967295 bytes]".len();
const CHANGED_TEXT: &str = "[text unavailable: changed]";

pub(super) struct Context<'a> {
    pub(super) paths: &'a [&'a Path],
    pub(super) root_notice: Option<&'a str>,
    pub(super) listing_left_out: LeftOutCounts,
    pub(super) not_code: usize,
    pub(super) duration_ms: u64,
}

pub(super) enum View<'a> {
    Callers(&'a CallerFlags<'a>),
    Impact(&'a ImpactFlags<'a>, ImpactTarget<'a>),
    Path(&'a PathFlags<'a>, Option<Chain<'a>>),
}

pub(super) enum ImpactTarget<'a> {
    Name(&'a str),
    Path { path: &'a Path, seed_bytes: usize },
}

pub(super) struct Report<'a> {
    view: View<'a>,
    graph: &'a Graph,
    walk: Walk<'a>,
    check: &'a Check,
    context: Context<'a>,
    stamps: BTreeMap<usize, Stamp>,
    files: BTreeMap<&'a Path, FileImpact<'a>>,
    total: usize,
    start: usize,
    end: usize,
}

#[derive(Default)]
struct FileImpact<'a> {
    call: usize,
    reference: usize,
    import: usize,
    holders: BTreeSet<Node<'a>>,
}

impl<'a> FileImpact<'a> {
    fn count(&mut self, edge: &'a Edge) {
        match edge.role {
            EdgeRole::Call => self.call += 1,
            EdgeRole::Ref => self.reference += 1,
            EdgeRole::Import => self.import += 1,
        }
        if let Some(holder) = &edge.holder {
            self.holders.insert(Node::of(edge.file, holder));
        }
    }
}

#[derive(Default)]
struct Served {
    by_hop: Vec<usize>,
    changed: usize,
    text_hidden: usize,
}

impl<'a> Report<'a> {
    pub(super) fn new(
        view: View<'a>,
        graph: &'a Graph,
        mut walk: Walk<'a>,
        check: &'a Check,
        context: Context<'a>,
    ) -> Self {
        let impact = matches!(view, View::Impact(..));
        let page = match &view {
            View::Callers(flags) => Some((flags.limit, flags.offset)),
            View::Impact(flags, _) => Some((flags.limit, flags.offset)),
            View::Path(..) => None,
        };
        let (total, start, end) = if let Some((limit, offset)) = page {
            for hop in &mut walk.hops {
                hop.edges.sort_unstable_by_key(|site| {
                    let edge = site.edge;
                    (
                        !impact && site.definition.is_none(),
                        context.paths[edge.file],
                        site.definition.is_none(),
                        edge.line,
                        edge.column,
                        site.key,
                    )
                });
            }
            let total = walk.hops.iter().map(|hop| hop.edges.len()).sum::<usize>();
            let start = (offset as usize).min(total);
            (total, start, start.saturating_add(limit).min(total))
        } else {
            (0, 0, 0)
        };
        let mut files = BTreeMap::<_, FileImpact<'a>>::new();
        if impact {
            for site in walk.hops.iter().flat_map(|hop| &hop.edges) {
                files
                    .entry(context.paths[site.edge.file])
                    .or_default()
                    .count(site.edge);
            }
        }
        let stamps = graph
            .files
            .iter()
            .map(|file| (file.index, file.stamp))
            .collect();
        Self {
            view,
            graph,
            walk,
            check,
            context,
            stamps,
            files,
            total,
            start,
            end,
        }
    }

    /// A paged result can be empty even if the walk found calls.
    pub(super) fn found(&self) -> bool {
        self.total > 0 || self.chain().is_some()
    }

    fn chain(&self) -> Option<&Chain<'_>> {
        match &self.view {
            View::Callers(_) | View::Impact(..) => None,
            View::Path(_, chain) => chain.as_ref(),
        }
    }

    fn page(&self) -> impl Iterator<Item = (usize, &WalkedEdge<'_>)> {
        let callers = self
            .walk
            .hops
            .iter()
            .enumerate()
            .flat_map(|(n, hop)| hop.edges.iter().map(move |site| (n, site)))
            .skip(self.start)
            .take(self.end - self.start);
        // Keep hop numbers relative to B as in the walk. Serve the chain
        // from A, so those numbers run backwards in the chain array.
        let path = self
            .chain()
            .into_iter()
            .flat_map(|chain| (0..chain.edges.len()).rev().zip(&chain.edges));
        callers.chain(path)
    }

    fn usage<F: FnMut(usize) -> Read>(
        &self,
        reader: &mut UsageRead<F>,
        edge: &Edge,
    ) -> Option<(String, u32)> {
        reader.line(edge.file, self.stamps.get(&edge.file).copied(), edge.line)
    }

    pub(super) fn write(
        &self,
        out: &mut dyn Write,
        reader: &mut UsageRead<impl FnMut(usize) -> Read>,
    ) -> io::Result<Vec<String>> {
        let mut served = Served {
            by_hop: vec![0; self.walk.hops.len()],
            ..Served::default()
        };
        let json = match &self.view {
            View::Callers(flags) => flags.json,
            View::Impact(flags, _) => flags.json,
            View::Path(flags, _) => flags.json,
        };
        if json {
            self.write_json(out, reader, &mut served)
        } else {
            let text = self.text(reader, &mut served, MAX_STDOUT_CHARS);
            out.write_all(text.as_bytes())?;
            Ok(self.notices(&served))
        }
    }

    /// Reserve the last line and, when needed, the whole cut marker. Do not
    /// open a new file unless its first line can fit even if fully escaped.
    /// For the file already open, use the actual rendered length.
    fn text(
        &self,
        reader: &mut UsageRead<impl FnMut(usize) -> Read>,
        served: &mut Served,
        max: usize,
    ) -> String {
        let chain = self.chain();
        let mut footer = String::new();
        if let Some(chain) = chain {
            let unit = counted_form(chain.other_chains == 1, "chain", "chains");
            footer.push_str(&format!("other shortest {unit}: {}\n", other_chains(chain)));
        }
        footer.push_str(&format!("complete: {}\n", self.check.complete));
        let page_count = chain.map_or(self.end - self.start, |chain| chain.edges.len());
        // This marker is at least as long as any marker for this page (the
        // hidden count is maximal at zero; add the widest kept count).
        let reserve = self
            .text_cut(0, page_count)
            .map_or(0, |m| m.chars().count() + page_count.ilog10() as usize);
        let mut output = match (&self.view, chain) {
            (View::Path(flags, _), Some(chain)) => path_header(flags, chain),
            _ => String::new(),
        };
        let mut chars = output.chars().count();
        let footer_chars = footer.chars().count();
        let file_reserve = self.file_cut(0).map_or(0, |marker| {
            marker.chars().count() + self.files.len().ilog10() as usize
        });
        let impact = matches!(self.view, View::Impact(..));
        let mut previous = None;
        let mut shown = 0;
        for (n, site) in self.page() {
            let edge = site.edge;
            let key = (n, (!impact).then_some(site.key));
            let mut row = if chain.is_some() || previous == Some(key) {
                String::new()
            } else {
                match key.1 {
                    Some(key) => hop_header(n, key),
                    None => format!("hop {}:\n", n + 1),
                }
            };
            row.push_str(&self.edge_prefix(site));
            let fixed = chars + row.chars().count() + 1 + footer_chars + file_reserve;
            let pending_marker = if shown + 1 == page_count { 0 } else { reserve };
            if !reader.holds(edge.file) && fixed + MAX_USAGE_CHARS + pending_marker >= max {
                break;
            }
            let usage = self.usage(reader, edge);
            let usage_text = usage.as_ref().map_or_else(
                || CHANGED_TEXT.to_owned(),
                |(text, cut)| shown_text(text, *cut, true),
            );
            let next = fixed + usage_text.chars().count();
            if next + pending_marker >= max {
                break;
            }
            row.push_str(&usage_text);
            row.push('\n');
            output.push_str(&row);
            chars = next - footer_chars - file_reserve;
            previous = Some(key);
            shown += 1;
            served.by_hop[n] += 1;
            served.changed += usize::from(usage.is_none());
        }
        served.text_hidden = page_count - shown;
        if let Some(marker) = self.text_cut(shown, page_count) {
            chars += marker.chars().count();
            output.push_str(&marker);
        }
        self.write_file_text(&mut output, chars + footer_chars, max, file_reserve);
        output.push_str(&footer);
        debug_assert!(output.chars().count() < max);
        output
    }

    fn file_cut(&self, shown: usize) -> Option<String> {
        elision_marker_with_remedy(
            shown,
            self.files.len(),
            "file summaries",
            "use --json for all file summaries",
        )
        .map(|marker| {
            format!(
                "{marker} ({} hidden by the text limit)\n",
                self.files.len() - shown
            )
        })
    }

    // File counts come from the full walk, even when every edge is off-page.
    fn write_file_text(&self, output: &mut String, mut chars: usize, max: usize, reserve: usize) {
        let mut shown = 0;
        for (path, file) in &self.files {
            let prior = file_prior(path, "");
            let mark = if prior == FilePrior::Source {
                String::new()
            } else {
                format!(" [{}]", prior.key())
            };
            let row = format!(
                "{}{mark}: call {}, ref {}, import {}; holders {}\n",
                quote_path(path),
                file.call,
                file.reference,
                file.import,
                file.holders.len()
            );
            let header = if shown == 0 { "files:\n" } else { "" };
            let next = chars + header.len() + row.chars().count();
            let pending = if shown + 1 == self.files.len() {
                0
            } else {
                reserve
            };
            if next + pending >= max {
                break;
            }
            output.push_str(header);
            output.push_str(&row);
            shown += 1;
            chars = next;
        }
        if let Some(marker) = self.file_cut(shown) {
            output.push_str(&marker);
        }
    }

    fn text_cut(&self, shown: usize, total: usize) -> Option<String> {
        let (unit, remedy) = match self.view {
            View::Callers(_) | View::Impact(..) => ("edges", PAGE_REMEDY),
            View::Path(..) => ("chain hops", "use --json for the full chain"),
        };
        elision_marker_with_remedy(shown, total, unit, remedy)
            .map(|marker| format!("{marker} ({} hidden by the text limit)\n", total - shown))
    }

    fn edge_prefix(&self, site: &WalkedEdge<'_>) -> String {
        let edge = site.edge;
        let path = quote_path(self.context.paths[edge.file]);
        let holder = edge
            .holder
            .as_ref()
            .map_or("file scope", |h| h.name.as_str());
        if matches!(self.view, View::Impact(..)) {
            return format!(
                "{path}:{}: [{}] ({}) ",
                edge.line,
                escape_text(holder),
                role(edge.role)
            );
        }
        let assignment = site
            .definition
            .map_or_else(|| "(name_only)".to_owned(), |line| format!("(def {line})"));
        format!(
            "{path}:{}: [{}] {assignment} ",
            edge.line,
            escape_text(holder)
        )
    }

    /// Stream the array so an explicit large page does not need one large
    /// buffer. Each edge and its verified line leave the renderer together.
    fn write_json(
        &self,
        out: &mut dyn Write,
        reader: &mut UsageRead<impl FnMut(usize) -> Read>,
        served: &mut Served,
    ) -> io::Result<Vec<String>> {
        out.write_all(match self.view {
            View::Callers(_) | View::Impact(..) => b"{\"edges\":[",
            View::Path(..) => b"{\"chain\":[",
        })?;
        let mut nodes = BTreeSet::new();
        for (index, (n, site)) in self.page().enumerate() {
            if index != 0 {
                out.write_all(b",")?;
            }
            if let Some(holder) = &site.edge.holder {
                nodes.insert(Node::of(site.edge.file, holder));
            }
            let usage = self.usage(reader, site.edge);
            serde_json::to_writer(&mut *out, &self.json_edge(n, site, usage.as_ref()))?;
            served.by_hop[n] += 1;
            served.changed += usize::from(usage.is_none());
        }
        out.write_all(b"],\"nodes\":[")?;
        for (index, node) in nodes.into_iter().enumerate() {
            if index != 0 {
                out.write_all(b",")?;
            }
            let path = self.context.paths[node.file];
            serde_json::to_writer(
                &mut *out,
                &json!({
                    "path": quote_path(path), "path_lossy": path.to_str().is_none(),
                    "name": node.name.as_str(), "first_line": node.first_line,
                }),
            )?;
        }
        self.write_file_json(out)?;
        let notices = self.notices(served);
        let suffix = self.envelope(served, &notices).to_string();
        out.write_all(b"],")?;
        out.write_all(&suffix.as_bytes()[1..])?;
        out.write_all(b"\n")?;
        Ok(notices)
    }

    fn write_file_json(&self, out: &mut dyn Write) -> io::Result<()> {
        if matches!(self.view, View::Impact(..)) {
            out.write_all(b"],\"files\":[")?;
            for (index, (path, file)) in self.files.iter().enumerate() {
                if index != 0 {
                    out.write_all(b",")?;
                }
                serde_json::to_writer(
                    &mut *out,
                    &json!({
                        "path": quote_path(path), "path_lossy": path.to_str().is_none(),
                        "file_kind": file_prior(path, "").key(),
                        "call": file.call, "ref": file.reference, "import": file.import, "holders": file.holders.len(),
                    }),
                )?;
            }
        }
        Ok(())
    }

    fn json_edge(&self, n: usize, site: &WalkedEdge<'_>, usage: Option<&(String, u32)>) -> Value {
        let edge = site.edge;
        let path = self.context.paths[edge.file];
        let holder = edge.holder.as_ref().map(|h| {
            json!({
                "name": h.name.as_str(), "first_line": h.first_line, "callable": h.callable,
            })
        });
        let impact = matches!(self.view, View::Impact(..));
        let definition_key = if impact { "definition" } else { "def_line" };
        let mut item = json!({
            "hop": n + 1, "path": quote_path(path), "path_lossy": path.to_str().is_none(),
            "line": edge.line, "column": edge.column, "holder": holder, "callee": site.key.name.as_str(),
            "family": family(site.key.family), "namespace": namespace(site.key.namespace),
            "kind": if site.definition.is_some() { "assigned" } else { "name_only" },
            (definition_key): site.definition, "name_only": site.definition.is_none(), "back_edge": site.back_edge,
            "text": usage.map(|(text, _)| text), "truncated_bytes": usage.map_or(0, |(_, cut)| *cut),
            "text_reason": usage.is_none().then_some("changed"),
        });
        if impact {
            item["role"] = json!(role(edge.role));
        }
        item
    }

    fn envelope(&self, served: &Served, notices: &[String]) -> Value {
        let graph = self.graph;
        let walk = &self.walk;
        let check = self.check;
        let hops: Vec<_> = walk.hops.iter().zip(&served.by_hop).enumerate().map(|(n, (hop, listed))| {
            let nodes: BTreeSet<_> = hop.edges.iter().filter_map(|site| {
                site.edge.holder.as_ref().map(|holder| Node::of(site.edge.file, holder))
            }).collect();
            let total = hop.edges.len() + hop.hidden();
            json!({
                "hop": n + 1, "listed": listed, "hidden": total - listed, "total": total,
                "nodes": nodes.len(), "back_edges": hop.back_edges,
                "names_expanded": hop.names_expanded, "names_not_expanded": hop.names_not_expanded,
                "hidden_names": hop.hidden_names, "hidden_nodes": hop.hidden_nodes,
                "hidden_edges": hop.hidden_edges, "hidden_long_holders": hop.hidden_long_holders,
            })
        }).collect();
        let left_out = graph
            .left_out
            .iter()
            .zip(self.context.listing_left_out.iter())
            .map(|((reason, count), (_, listing))| (reason.key(), count + listing))
            .collect::<BTreeMap<_, _>>();
        let unparsed = graph.unparsed_by_reason();
        let (op, query) = match &self.view {
            View::Callers(flags) => (
                "callers",
                json!({
                    "name": flags.name, "depth": flags.depth, "limit": flags.limit,
                    "offset": flags.offset, "definitions": graph.definitions,
                }),
            ),
            View::Impact(flags, target) => ("impact", self.impact_query(flags, target)),
            View::Path(flags, _) => (
                "path",
                json!({
                    "from": flags.from, "to": flags.to, "max_depth": MAX_DEPTH,
                    "from_definitions": graph.from_definitions, "to_definitions": graph.definitions,
                }),
            ),
        };
        let mut envelope = json!({
            "version": 1, "op": op, "complete": check.complete, "query": query,
            "hops": hops, "bounds": self.bounds(served), "left_out": left_out,
            "parse": { "files": graph.files.len(), "bytes": graph.parsed_bytes, "admitted": graph.admitted,
                "not_code": self.context.not_code, "syntax_error": graph.syntax_errors.len(), "unparsed": unparsed },
            "cost": { "edge_count": graph.edge_count, "max_call_sites_in_file": graph.max_calls,
                "max_call_sites_path": graph.max_calls_index.map(|index| quote_path(self.context.paths[index])),
                "nodes_visited": walk.nodes_visited, "edges_walked": walk.edges_walked,
                "names_expanded_per_hop": walk.hops.iter().map(|hop| hop.names_expanded).collect::<Vec<_>>(),
                "bytes_read_1": graph.bytes_read_1, "bytes_read_2": graph.bytes_read_2,
                "pattern_bytes": check.pattern_bytes, "reread_bytes": check.reread_bytes },
            "notices": notices, "duration_ms": self.context.duration_ms,
        });
        if let View::Impact(_, target) = &self.view {
            envelope["seeds"] = json!(walk.seeds.iter().collect::<Vec<_>>());
            if let ImpactTarget::Path { seed_bytes, .. } = target {
                envelope["parse"]["seed_bytes"] = json!(seed_bytes);
            }
        }
        if matches!(self.view, View::Path(..)) {
            let chain = self.chain();
            envelope["chain_name_only"] = json!(chain.is_some_and(|chain| chain.name_only));
            envelope["other_chains"] = json!(chain.map_or(0, |chain| chain.other_chains));
            envelope["other_chains_capped"] =
                json!(chain.is_some_and(|chain| chain.other_chains_capped));
            envelope["cost"]["chains_counted"] =
                json!(chain.map_or(0, |chain| chain.other_chains + 1));
        }
        envelope
    }

    fn impact_query(&self, flags: &ImpactFlags<'_>, target: &ImpactTarget<'_>) -> Value {
        match target {
            ImpactTarget::Name(name) => json!({
                "name": name, "depth": flags.depth, "limit": flags.limit,
                "offset": flags.offset, "definitions": self.graph.definitions,
            }),
            ImpactTarget::Path { path, .. } => {
                let loss = &self.check.seed_loss;
                json!({
                    "path": quote_path(path), "path_lossy": path.to_str().is_none(),
                    "depth": flags.depth, "limit": flags.limit, "offset": flags.offset,
                    "seed_demand": loss.demand, "seed_kept": loss.kept, "seed_cut": loss.cut,
                    "seed_long": loss.long, "seed_scan": loss.scan_state().key(),
                })
            }
        }
    }

    fn bounds(&self, served: &Served) -> Value {
        let check = self.check;
        let class_a: BTreeMap<_, _> = check
            .rows
            .iter()
            .map(|(reason, row)| {
                (
                    *reason,
                    json!({ "files": row.files, "matched": row.matched }),
                )
            })
            .collect();
        let hops = &self.walk.hops;
        json!({
            "class_a": class_a, "class_a_stop": check.class_a_notice(),
            "read_failed": check.read_failed, "now_left_out": check.now_left_out,
            "names_not_expanded": hops.iter().map(|hop| hop.names_not_expanded).sum::<usize>(),
            "hidden_names": hops.iter().map(|hop| hop.hidden_names).sum::<usize>(),
            "hidden_nodes": hops.iter().map(|hop| hop.hidden_nodes).sum::<usize>(),
            "hidden_edges": hops.iter().map(|hop| hop.hidden_edges).sum::<usize>(),
            "hidden_long_holders": hops.iter().map(|hop| hop.hidden_long_holders).sum::<usize>(),
            "long_names": self.graph.long_names, "long_import_names": self.graph.long_import_names,
            "offset_hidden": self.start, "limit_hidden": self.total - self.end, "text_hidden": served.text_hidden,
        })
    }

    fn notices(&self, served: &Served) -> Vec<String> {
        let mut notices = Vec::new();
        if let Some(root) = self.context.root_notice {
            notices.push(escape_text(root).into_owned());
        }
        if let Some(marker) = self.coverage_marker() {
            notices.push(marker);
        }
        notices.extend(self.check.accounting_notice.iter().cloned());
        if self.start > 0 || self.end < self.total {
            let offset = self.start;
            let limit = self.total - self.end;
            let offset_unit = counted_form(offset == 1, "edge", "edges");
            let limit_unit = counted_form(limit == 1, "edge", "edges");
            notices.push(format!(
                "page: --offset hides {offset} {offset_unit}; --limit hides {limit} {limit_unit} — {PAGE_REMEDY}"
            ));
        }
        if served.changed > 0 {
            let changed = served.changed;
            let phrase = match self.view {
                View::Callers(_) | View::Impact(..) => {
                    counted_form(changed == 1, "edge has", "edges have")
                }
                View::Path(..) => counted_form(changed == 1, "chain hop has", "chain hops have"),
            };
            notices.push(format!(
                "{changed} {phrase} no text (changed); run the query again"
            ));
        }
        if let Some(chain) = self.chain().filter(|chain| chain.other_chains_capped) {
            notices.push(format!(
                "chain count capped: {} other shortest chains — {CHAIN_REMEDY}",
                other_chains(chain)
            ));
        }
        if !self.found() && self.check.complete {
            let files = self.graph.files.len();
            let file_unit = counted_form(files == 1, "file", "files");
            let definitions = self.graph.definitions;
            let definition_unit = counted_form(definitions == 1, "definition", "definitions");
            notices.push(match &self.view {
                View::Callers(flags) => format!(
                    "no call of \"{}\" in {files} parsed {file_unit} ({definitions} {definition_unit})",
                    escape_text(flags.name)
                ),
                View::Impact(_, ImpactTarget::Name(name)) => format!(
                    "no use of \"{}\" in {files} parsed {file_unit} ({definitions} {definition_unit})",
                    escape_text(name)
                ),
                View::Impact(_, ImpactTarget::Path { path, .. }) => {
                    let path = quote_path(path);
                    let kept = self.check.seed_loss.kept;
                    if kept == 0 {
                        format!("0 top-level declarations in {path}")
                    } else {
                        let unit = counted_form(kept == 1, "declaration", "declarations");
                        format!("no use of {kept} top-level {unit} in {path}")
                    }
                }
                View::Path(flags, _) => {
                    let from = self.graph.from_definitions;
                    let from_unit = counted_form(from == 1, "definition", "definitions");
                    format!(
                        "no chain from \"{}\" to \"{}\" within {MAX_DEPTH} hops in {files} parsed {file_unit} ({from} {from_unit} and {definitions} {definition_unit})",
                        escape_text(flags.from),
                        escape_text(flags.to)
                    )
                }
            });
        }
        notices
    }

    fn coverage_marker(&self) -> Option<String> {
        let graph = self.graph;
        let check = self.check;
        let mut counts = Vec::new();
        for ((reason, build), (_, listing)) in graph
            .left_out
            .iter()
            .zip(self.context.listing_left_out.iter())
        {
            let files = build + listing;
            if files > 0 {
                let unit = counted_form(files == 1, "file", "files");
                counts.push(format!("{}: {files} {unit} left out", reason.key()));
            }
        }
        counts.extend(check.rows.iter().map(|(reason, row)| {
            let unit = counted_form(row.files == 1, "file", "files");
            format!("{reason}: {} {unit}, {} matched", row.files, row.matched)
        }));
        counts.extend(check.notice());
        if check.read_failed > 0 || check.now_left_out > 0 {
            counts.push(format!(
                "re-read: {} failed, {} now left out",
                check.read_failed, check.now_left_out
            ));
        }
        for (n, hop) in self.walk.hops.iter().enumerate() {
            let unexpanded = hop.names_not_expanded;
            let hidden = hop.hidden();
            if unexpanded > 0 || hidden > 0 {
                let name_unit = counted_form(unexpanded == 1, "name", "names");
                let edge_unit = counted_form(hidden == 1, "edge", "edges");
                counts.push(format!("hop {}: {unexpanded} {name_unit} not expanded; {hidden} {edge_unit} hidden (names {}, nodes {}, edges {}, long holders {})",
                    n + 1, hop.hidden_names, hop.hidden_nodes, hop.hidden_edges, hop.hidden_long_holders));
            }
        }
        if graph.long_names > 0 || graph.long_import_names > 0 {
            let callee_unit = counted_form(graph.long_names == 1, "callee", "callees");
            let import_unit = counted_form(graph.long_import_names == 1, "import", "imports");
            counts.push(format!(
                "{} long {callee_unit} and {} long {import_unit} ignored",
                graph.long_names, graph.long_import_names
            ));
        }
        (!counts.is_empty()).then(|| {
            format!(
                "coverage: complete {}; {} — use --root to narrow the graph",
                self.check.complete,
                counts.join("; ")
            )
        })
    }
}

fn path_header(flags: &PathFlags<'_>, chain: &Chain<'_>) -> String {
    // A selected chain always has at least one edge.
    let depth = chain.edges.len();
    let target = chain.edges[depth - 1].key;
    let unit = counted_form(depth == 1, "hop", "hops");
    let kind = if chain.name_only {
        "name_only"
    } else {
        "assigned"
    };
    format!(
        "path: {} {} {} -> {} ({depth} {unit}, {kind})\n",
        family(target.family),
        namespace(target.namespace),
        escape_text(flags.from),
        escape_text(flags.to)
    )
}

fn other_chains(chain: &Chain<'_>) -> String {
    if chain.other_chains_capped {
        format!("at least {}", chain.other_chains)
    } else {
        chain.other_chains.to_string()
    }
}

fn hop_header(n: usize, key: &Key) -> String {
    format!(
        "hop {}: {} {} {}\n",
        n + 1,
        family(key.family),
        namespace(key.namespace),
        escape_text(key.name.as_str())
    )
}

fn role(role: EdgeRole) -> &'static str {
    match role {
        EdgeRole::Call => "call",
        EdgeRole::Ref => "ref",
        EdgeRole::Import => "import",
    }
}

fn family(family: Family) -> &'static str {
    match family {
        Family::Rust => "rust",
        Family::JavaScript => "javascript",
        Family::Python => "python",
        Family::Go => "go",
        Family::Java => "java",
        Family::C => "c",
        Family::Cpp => "cpp",
        Family::CSharp => "csharp",
        Family::Ruby => "ruby",
        Family::Kotlin => "kotlin",
        Family::Swift => "swift",
        Family::Bash => "bash",
    }
}

fn namespace(namespace: Namespace) -> &'static str {
    match namespace {
        Namespace::Function => "fn",
        Namespace::Macro => "macro",
    }
}

#[cfg(test)]
#[path = "render_tests.rs"]
mod tests;
