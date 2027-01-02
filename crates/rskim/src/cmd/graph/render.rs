//! Render graph results without changing the coverage verdict.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::Path;

use serde_json::{Map, Value, json};

use super::args::{CallerFlags, ImpactFlags, MAX_DEPTH, PathFlags};
use super::build::{Edge, EdgeRole, Family, Graph, Key, MacroCount, Namespace, Stamp};
use super::complete::Check;
use super::read::UsageRead;
use super::walk::{Chain, Node, Walk, WalkedEdge};
use crate::cmd::search::rank::{FilePrior, file_prior};
use crate::cmd::search::scan::LINE_WIDTH_CAP;
use crate::cmd::search::universe::{LeftOut, LeftOutCounts, Read};
use crate::output::{
    MAX_STDOUT_CHARS, counted_form, elision_marker_with_remedy, escape_text, quote_path, shown_text,
};

use super::cycles::{CycleGroup, CycleReport, Kinds};
use crate::cmd::search::roles::SpecifierKind;

// These text-only limits preserve the full JSON and coverage verdict.
const MAX_GROUPS_LISTED: usize = 4;
const MAX_MEMBERS_LISTED: usize = 256;
const MAX_EXAMPLE_EDGES_LISTED: usize = 8;
const _: () = assert!(MAX_MEMBERS_LISTED < super::build::GRAPH_PARSE_BUDGET_FILES);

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

impl View<'_> {
    /// The unread blocks of an `impact PATH` file can hide seeds, so a hit and a
    /// miss both need that notice first. The name counts of the other forms go
    /// first on a hit only; on a miss they join the no-result note.
    fn pre_content_notes(&self, graph: &Graph, found: bool) -> [Option<String>; 2] {
        match self {
            Self::Impact(
                _,
                ImpactTarget::Path {
                    path,
                    unread_macros,
                    ..
                },
            ) => [seed_macro_note(path, *unread_macros), None],
            _ if found => self.macro_notes(graph, true),
            _ => [None, None],
        }
    }

    fn macro_notes(&self, graph: &Graph, include_name: bool) -> [Option<String>; 2] {
        let note = |name| macro_note(include_name.then_some(name), graph.target_unread_macros);
        match self {
            Self::Callers(flags) => [note(flags.name), None],
            Self::Impact(_, ImpactTarget::Name(name)) => [note(name), None],
            Self::Impact(_, ImpactTarget::Path { .. }) => [None, None],
            Self::Path(flags, _) => [
                macro_note(Some(flags.from), graph.from_unread_macros),
                macro_note(Some(flags.to), graph.target_unread_macros),
            ],
        }
    }
}

fn macro_note(name: Option<&str>, count: MacroCount) -> Option<String> {
    let MacroCount { blocks, files } = count;
    if blocks == 0 {
        return None;
    }
    let block_unit = counted_form(blocks == 1, "block", "blocks");
    let file_unit = counted_form(files == 1, "file", "files");
    let text = format!("{blocks} macro {block_unit} in {files} {file_unit} not read");
    Some(match name {
        Some(name) => format!("\"{}\": {text}", escape_text(name)),
        None => text,
    })
}

fn seed_macro_note(path: &Path, blocks: usize) -> Option<String> {
    if blocks == 0 {
        return None;
    }
    let block_unit = counted_form(blocks == 1, "block", "blocks");
    let owner = counted_form(blocks == 1, "its", "their");
    let path = quote_path(path);
    Some(format!(
        "{path}: {blocks} macro {block_unit} not read; {owner} items are not seeds"
    ))
}

pub(super) enum ImpactTarget<'a> {
    Name(&'a str),
    Path {
        path: &'a Path,
        seed_bytes: usize,
        unread_macros: usize,
    },
}

/// Keep coverage and file context apart from the operation's result.
pub(super) struct Report<'a> {
    graph: &'a Graph,
    check: &'a Check,
    context: Context<'a>,
    stamps: BTreeMap<usize, Stamp>,
    payload: Payload<'a>,
}

/// Only results from a walk carry hop data and a page.
enum Payload<'a> {
    Walk {
        view: View<'a>,
        walk: Walk<'a>,
        page: WalkPage<'a>,
    },
    Cycles {
        json: bool,
        result: CycleReport,
    },
}

/// Borrow the cycles payload without a walk, page, or usage reader.
struct CycleRender<'r, 'a> {
    report: &'r Report<'a>,
    result: &'r CycleReport,
}

/// Keep unpaged file counts and the selected range together.
struct WalkPage<'a> {
    files: BTreeMap<&'a Path, FileImpact<'a>>,
    total: usize,
    start: usize,
    end: usize,
}

/// Borrow the walk payload once rather than look it up for each row.
struct WalkRender<'r, 'a> {
    report: &'r Report<'a>,
    view: &'r View<'a>,
    walk: &'r Walk<'a>,
    page: &'r WalkPage<'a>,
}

/// Keep the legacy JSON fields that must precede shared fields.
struct WalkEnvelope {
    query: Value,
    hops: Vec<Value>,
    bounds: Map<String, Value>,
    cost: Value,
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
    has_cut_line: bool,
}

impl<'a> Report<'a> {
    /// Cycles report paths only, so no usage stamps are needed.
    pub(super) fn for_cycles(
        json: bool,
        graph: &'a Graph,
        result: CycleReport,
        check: &'a Check,
        context: Context<'a>,
    ) -> Self {
        Self {
            graph,
            check,
            context,
            stamps: BTreeMap::new(),
            payload: Payload::Cycles { json, result },
        }
    }

    /// Sort the walk once and keep file summaries independent of the page.
    pub(super) fn for_walk(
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
            graph,
            check,
            context,
            stamps,
            payload: Payload::Walk {
                view,
                walk,
                page: WalkPage {
                    files,
                    total,
                    start,
                    end,
                },
            },
        }
    }

    /// A paged result can be empty even if the walk found calls.
    pub(super) fn found(&self) -> bool {
        match &self.payload {
            Payload::Walk { view, walk, page } => WalkRender {
                report: self,
                view,
                walk,
                page,
            }
            .found(),
            Payload::Cycles { result, .. } => CycleRender {
                report: self,
                result,
            }
            .found(),
        }
    }

    /// Only unread blocks need a notice before the result.
    pub(super) fn pre_content_notices(&self) -> impl Iterator<Item = String> {
        match &self.payload {
            Payload::Walk { view, .. } => view.pre_content_notes(self.graph, self.found()),
            Payload::Cycles { .. } => [None, None],
        }
        .into_iter()
        .flatten()
    }

    /// Dispatch output without changing the operation's coverage verdict.
    pub(super) fn write(
        &self,
        out: &mut dyn Write,
        reader: &mut UsageRead<impl FnMut(usize) -> Read>,
        pre_notice: impl FnOnce(&str),
    ) -> io::Result<Vec<String>> {
        match &self.payload {
            Payload::Walk { view, walk, page } => WalkRender {
                report: self,
                view,
                walk,
                page,
            }
            .write(out, reader, pre_notice),
            Payload::Cycles { json, result } => CycleRender {
                report: self,
                result,
            }
            .write(out, *json),
        }
    }

    /// Combine omissions from the listing and the build in reason order.
    fn left_out(&self) -> impl Iterator<Item = (LeftOut, u64)> + '_ {
        self.graph
            .left_out
            .iter()
            .zip(self.context.listing_left_out.iter())
            .map(|((reason, build), (_, listing))| (reason, build + listing))
    }

    /// Build the common fields. Insert optional walk fields at their original
    /// positions because JSON output preserves insertion order.
    fn shared_envelope(
        &self,
        op: &str,
        text_hidden: usize,
        notices: &[String],
        walk: Option<WalkEnvelope>,
    ) -> Value {
        let graph = self.graph;
        let check = self.check;
        let left_out: BTreeMap<_, _> = self
            .left_out()
            .map(|(reason, n)| (reason.key(), n))
            .collect();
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
        let mut bounds = Map::from_iter([
            ("class_a".into(), json!(class_a)),
            ("class_a_stop".into(), json!(check.class_a_notice())),
            ("read_failed".into(), json!(check.read_failed)),
            ("now_left_out".into(), json!(check.now_left_out)),
        ]);
        let mut envelope = json!({ "version": 1, "op": op, "complete": check.complete });
        let cost = walk.map(|walk| {
            envelope["query"] = walk.query;
            envelope["hops"] = Value::Array(walk.hops);
            bounds.extend(walk.bounds);
            walk.cost
        });
        bounds.insert("text_hidden".into(), json!(text_hidden));
        envelope["bounds"] = Value::Object(bounds);
        envelope["left_out"] = json!(left_out);
        envelope["parse"] = json!({
            "files": graph.files.len(), "bytes": graph.parsed_bytes, "admitted": graph.admitted,
            "not_code": self.context.not_code, "syntax_error": graph.syntax_errors.len(),
            "unparsed": graph.unparsed_by_reason(),
        });
        if let Some(cost) = cost {
            envelope["cost"] = cost;
        }
        envelope["notices"] = json!(notices);
        envelope["duration_ms"] = json!(self.context.duration_ms);
        envelope
    }

    /// Keep the root, coverage and accounting notices in the same order.
    fn shared_notices(&self, coverage: Option<String>) -> Vec<String> {
        let mut notices = Vec::new();
        if let Some(root) = self.context.root_notice {
            notices.push(escape_text(root).into_owned());
        }
        notices.extend(coverage);
        notices.extend(self.check.accounting_notice.iter().cloned());
        notices
    }

    /// Use the same class A and universe counts for every operation.
    fn coverage_counts(&self) -> Vec<String> {
        let check = self.check;
        let mut counts = Vec::new();
        for (reason, files) in self.left_out() {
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
        counts
    }

    /// Format coverage once after the operation adds its own counts.
    fn coverage_marker(&self, counts: &[String]) -> Option<String> {
        (!counts.is_empty()).then(|| {
            format!(
                "coverage: complete {}; {} — use --root to narrow the graph",
                self.check.complete,
                counts.join("; ")
            )
        })
    }
}

impl CycleRender<'_, '_> {
    /// Both multi-file groups and singleton cycles qualify as results.
    fn found(&self) -> bool {
        !(self.result.groups.is_empty() && self.result.self_imports.is_empty())
    }

    /// Resolve original candidate indices, not compact resolver vertex IDs.
    fn path(&self, index: usize) -> io::Result<&Path> {
        self.report
            .context
            .paths
            .get(index)
            .copied()
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidData, "cycle path is not a candidate")
            })
    }

    /// Each omitted-item marker has its own unit. None changes coverage.
    fn text(&self, max: usize) -> io::Result<String> {
        let result = self.result;
        let groups_listed = result.groups.len().min(MAX_GROUPS_LISTED);
        let mut footer = String::new();
        more(
            &mut footer,
            result.groups.len() - groups_listed,
            "group",
            "groups",
        );
        let counts = &result.counts;
        footer.push_str(&format!(
            "groups: {}; self-imports: {}\nspecifiers: {} resolved, {} unresolved, {} refused, {} dropped, {} targets not parsed; out_of_scope: {}\ncomplete: {}\n",
            result.groups.len(), result.self_imports.len(), counts.resolved, counts.unresolved,
            counts.refused, counts.dropped, counts.target_not_parsed, self.report.graph.out_of_scope,
            self.report.check.complete,
        ));
        let total = groups_listed + result.self_imports.len();
        // Reserve for the longest possible cut marker, as for walk rows.
        let reserve = cycle_text_cut(0, total)
            .map_or(0, |marker| marker.chars().count() + total.ilog10() as usize);
        let mut chars = footer.chars().count();
        let mut output = String::new();
        let mut shown = 0;
        let groups = result
            .groups
            .iter()
            .take(groups_listed)
            .map(|group| (group, "group"));
        let self_imports = result
            .self_imports
            .iter()
            .map(|group| (group, "self-import"));
        for (group, label) in groups.chain(self_imports) {
            let block = self.text_group(group, label)?;
            let next = chars + block.chars().count();
            let pending_marker = if shown + 1 == total { 0 } else { reserve };
            if next + pending_marker >= max {
                break;
            }
            output.push_str(&block);
            chars = next;
            shown += 1;
        }
        if let Some(marker) = cycle_text_cut(shown, total) {
            output.push_str(&marker);
        }
        output.push_str(&footer);
        Ok(output)
    }

    /// Keep a group and its listing markers together at the character bound.
    fn text_group(&self, group: &CycleGroup, label: &str) -> io::Result<String> {
        let members = group.members.len();
        let edges = group.pairs.len();
        let member_unit = counted_form(members == 1, "member", "members");
        let edge_unit = counted_form(edges == 1, "edge", "edges");
        let kinds = kind_names(group.kinds).collect::<Vec<_>>().join(", ");
        let mut text = format!(
            "{label}: {members} {member_unit}, {edges} {edge_unit}; kinds: {kinds}; load_time: {}\n  members: ",
            group.load_time,
        );
        let shown = members.min(MAX_MEMBERS_LISTED);
        self.append_paths(&mut text, group.members.iter().take(shown), ", ")?;
        text.push('\n');
        more(&mut text, members - shown, "member", "members");
        let example_edges = group.example.len();
        let shown = example_edges.min(MAX_EXAMPLE_EDGES_LISTED);
        let example = group
            .example
            .iter()
            .chain(group.example.first())
            .take(shown + 1);
        text.push_str("  example: ");
        self.append_paths(&mut text, example, " -> ")?;
        text.push('\n');
        more(&mut text, example_edges - shown, "edge", "edges");
        Ok(text)
    }

    /// Render only the selected indices. The caller chooses the path separator.
    fn append_paths<'i>(
        &self,
        text: &mut String,
        indices: impl Iterator<Item = &'i usize>,
        separator: &str,
    ) -> io::Result<()> {
        for (n, &index) in indices.enumerate() {
            if n != 0 {
                text.push_str(separator);
            }
            text.push_str(&quote_path(self.path(index)?));
        }
        Ok(())
    }

    /// Stream groups in resolver order, without the text listing bounds.
    fn write_json(&self, out: &mut dyn Write, notices: &[String]) -> io::Result<()> {
        out.write_all(b"{\"groups\":[")?;
        self.write_groups(out, &self.result.groups)?;
        out.write_all(b"],\"self_imports\":[")?;
        self.write_groups(out, &self.result.self_imports)?;
        out.write_all(b"],")?;
        let counts = &self.result.counts;
        let mut envelope = self.report.shared_envelope("cycles", 0, notices, None);
        envelope["counts"] = json!({
            "resolved": counts.resolved, "unresolved": counts.unresolved,
            "refused": counts.refused, "dropped": counts.dropped,
            "target_not_parsed": counts.target_not_parsed, "pairs": counts.pairs,
            "vertices": counts.vertices, "out_of_scope": self.report.graph.out_of_scope,
        });
        let suffix = envelope.to_string();
        writeln!(out, "{}", suffix.trim_start_matches('{'))
    }

    /// Keep endpoint fields as path strings. The group flag covers all of them
    /// because examples and pair endpoints are subsets of its members.
    fn write_groups(&self, out: &mut dyn Write, groups: &[CycleGroup]) -> io::Result<()> {
        for (n, group) in groups.iter().enumerate() {
            if n != 0 {
                out.write_all(b",")?;
            }
            let members = group
                .members
                .iter()
                .map(|&i| self.path(i))
                .collect::<io::Result<Vec<_>>>()?;
            let pairs = group.pairs.iter().map(|pair| -> io::Result<_> {
                Ok(json!({
                    "from": quote_path(self.path(pair.from)?), "to": quote_path(self.path(pair.to)?),
                    "kinds": kind_names(pair.kinds).collect::<Vec<_>>(),
                }))
            }).collect::<io::Result<Vec<_>>>()?;
            let example = group
                .example
                .iter()
                .map(|&i| self.path(i).map(quote_path))
                .collect::<io::Result<Vec<_>>>()?;
            serde_json::to_writer(
                &mut *out,
                &json!({
                    "members": members.iter().map(|path| quote_path(path)).collect::<Vec<_>>(),
                    "member_count": members.len(), "pairs": pairs, "edge_count": pairs.len(),
                    "example": example, "example_edges": example.len(),
                    "kinds": kind_names(group.kinds).collect::<Vec<_>>(), "load_time": group.load_time,
                    "path_lossy": members.iter().any(|path| path.to_str().is_none()),
                }),
            )?;
        }
        Ok(())
    }

    /// Match the graph notice order. A dropped long specifier can make the
    /// answer incomplete even when no file needed a class A re-read.
    fn notices(&self) -> Vec<String> {
        let report = self.report;
        let mut counts = report.coverage_counts();
        if self.result.counts.dropped > 0 {
            let n = self.result.counts.dropped;
            let unit = counted_form(n == 1, "specifier", "specifiers");
            counts.push(format!("{n} long {unit} dropped"));
        }
        let mut notices = report.shared_notices(report.coverage_marker(&counts));
        if !self.found() && report.check.complete {
            let files = report.graph.files.len();
            let unit = counted_form(files == 1, "file", "files");
            notices.push(format!("no import cycle in {files} parsed {unit}"));
        }
        notices
    }

    /// Cycles output does not read any usage lines.
    fn write(&self, out: &mut dyn Write, json: bool) -> io::Result<Vec<String>> {
        let notices = self.notices();
        if json {
            self.write_json(out, &notices)?;
        } else {
            out.write_all(self.text(MAX_STDOUT_CHARS)?.as_bytes())?;
        }
        Ok(notices)
    }
}

/// Give the number left out by one listing bound, not by the character bound.
fn more(out: &mut String, omitted: usize, singular: &str, plural: &str) {
    if omitted > 0 {
        let unit = counted_form(omitted == 1, singular, plural);
        out.push_str(&format!("  {omitted} more {unit}\n"));
    }
}

/// A block is a multi-file group or a self-import, with its own labels.
fn cycle_text_cut(shown: usize, total: usize) -> Option<String> {
    text_cut(shown, total, "cycle blocks", "use --json for all cycles")
}

/// Fix the public kind labels independently of Rust's enum spelling.
fn kind_names(kinds: Kinds) -> impl Iterator<Item = &'static str> {
    kinds.iter().map(|kind| match kind {
        SpecifierKind::Value => "value",
        SpecifierKind::Type => "type",
        SpecifierKind::Load => "load",
        SpecifierKind::TypeChecking => "type_checking",
        SpecifierKind::Local => "local",
    })
}

impl WalkRender<'_, '_> {
    /// Count all walk results, not just those on the selected page.
    fn found(&self) -> bool {
        self.page.total > 0 || self.chain().is_some()
    }

    fn chain(&self) -> Option<&Chain<'_>> {
        match self.view {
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
            .skip(self.page.start)
            .take(self.page.end - self.page.start);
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
        reader.line(
            edge.file,
            self.report.stamps.get(&edge.file).copied(),
            edge.line,
        )
    }

    fn write(
        &self,
        out: &mut dyn Write,
        reader: &mut UsageRead<impl FnMut(usize) -> Read>,
        pre_notice: impl FnOnce(&str),
    ) -> io::Result<Vec<String>> {
        let mut served = Served {
            by_hop: vec![0; self.walk.hops.len()],
            ..Served::default()
        };
        let json = match self.view {
            View::Callers(flags) => flags.json,
            View::Impact(flags, _) => flags.json,
            View::Path(flags, _) => flags.json,
        };
        if json {
            self.write_json(out, reader, &mut served)
        } else {
            let text = self.text(reader, &mut served, MAX_STDOUT_CHARS);
            if served.has_cut_line {
                pre_notice(crate::output::CUT_LINE_NOTICE);
            }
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
        footer.push_str(&format!("complete: {}\n", self.report.check.complete));
        let page_count = chain.map_or(self.page.end - self.page.start, |chain| chain.edges.len());
        // This marker is at least as long as any marker for this page (the
        // hidden count is maximal at zero; add the widest kept count).
        let reserve = self
            .text_cut(0, page_count)
            .map_or(0, |m| m.chars().count() + page_count.ilog10() as usize);
        let mut output = match (self.view, chain) {
            (View::Path(flags, _), Some(chain)) => path_header(flags, chain),
            _ => String::new(),
        };
        let mut chars = output.chars().count();
        let footer_chars = footer.chars().count();
        let file_reserve = self.file_cut(0).map_or(0, |marker| {
            marker.chars().count() + self.page.files.len().ilog10() as usize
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
            served.has_cut_line |= usage.is_some_and(|(_, cut)| cut > 0);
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
        text_cut(
            shown,
            self.page.files.len(),
            "file summaries",
            "use --json for all file summaries",
        )
    }

    // File counts come from the full walk, even when every edge is off-page.
    fn write_file_text(&self, output: &mut String, mut chars: usize, max: usize, reserve: usize) {
        let mut shown = 0;
        for (path, file) in &self.page.files {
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
            let pending = if shown + 1 == self.page.files.len() {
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
        text_cut(shown, total, unit, remedy)
    }

    fn edge_prefix(&self, site: &WalkedEdge<'_>) -> String {
        let edge = site.edge;
        let path = quote_path(self.report.context.paths[edge.file]);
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
            let path = self.report.context.paths[node.file];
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
        let mut all_notices: Vec<_> = self.report.pre_content_notices().collect();
        let json_notices = if all_notices.is_empty() {
            &notices
        } else {
            all_notices.extend(notices.iter().cloned());
            &all_notices
        };
        let suffix = self.envelope(served, json_notices).to_string();
        out.write_all(b"],")?;
        out.write_all(&suffix.as_bytes()[1..])?;
        out.write_all(b"\n")?;
        Ok(notices)
    }

    fn write_file_json(&self, out: &mut dyn Write) -> io::Result<()> {
        if matches!(self.view, View::Impact(..)) {
            out.write_all(b"],\"files\":[")?;
            for (index, (path, file)) in self.page.files.iter().enumerate() {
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
        let path = self.report.context.paths[edge.file];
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
        let graph = self.report.graph;
        let walk = self.walk;
        let check = self.report.check;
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
        let (op, mut query) = match self.view {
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
        let target = graph.target_unread_macros.blocks;
        let from = graph.from_unread_macros.blocks;
        if matches!(self.view, View::Path(..)) {
            if from != 0 || target != 0 {
                query["macro_blocks_not_read"] = json!({"from": from, "to": target});
            }
        } else if target != 0 {
            query["macro_blocks_not_read"] = json!(target);
        }
        let cost = json!({
            "edge_count": graph.edge_count, "max_call_sites_in_file": graph.max_calls,
            "max_call_sites_path": graph.max_calls_index.map(|index| quote_path(self.report.context.paths[index])),
            "nodes_visited": walk.nodes_visited, "edges_walked": walk.edges_walked,
            "names_expanded_per_hop": walk.hops.iter().map(|hop| hop.names_expanded).collect::<Vec<_>>(),
            "bytes_read_1": graph.bytes_read_1, "bytes_read_2": graph.bytes_read_2,
            "pattern_bytes": check.pattern_bytes, "reread_bytes": check.reread_bytes,
        });
        let walk_fields = WalkEnvelope {
            query,
            hops,
            bounds: self.walk_bounds(),
            cost,
        };
        let mut envelope =
            self.report
                .shared_envelope(op, served.text_hidden, notices, Some(walk_fields));
        if let View::Impact(_, target) = self.view {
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
                "offset": flags.offset, "definitions": self.report.graph.definitions,
            }),
            ImpactTarget::Path {
                path,
                unread_macros,
                ..
            } => {
                let loss = &self.report.check.seed_loss;
                let mut query = json!({
                    "path": quote_path(path), "path_lossy": path.to_str().is_none(),
                    "depth": flags.depth, "limit": flags.limit, "offset": flags.offset,
                    "seed_demand": loss.demand, "seed_kept": loss.kept, "seed_cut": loss.cut,
                    "seed_long": loss.long, "seed_scan": loss.scan_state().key(),
                });
                if *unread_macros != 0 {
                    query["macro_blocks_not_read"] = json!(unread_macros);
                }
                query
            }
        }
    }

    /// Keep the traversal and page counters out of results without a walk.
    fn walk_bounds(&self) -> Map<String, Value> {
        let hops = &self.walk.hops;
        [
            (
                "names_not_expanded",
                json!(hops.iter().map(|hop| hop.names_not_expanded).sum::<usize>()),
            ),
            (
                "hidden_names",
                json!(hops.iter().map(|hop| hop.hidden_names).sum::<usize>()),
            ),
            (
                "hidden_nodes",
                json!(hops.iter().map(|hop| hop.hidden_nodes).sum::<usize>()),
            ),
            (
                "hidden_edges",
                json!(hops.iter().map(|hop| hop.hidden_edges).sum::<usize>()),
            ),
            (
                "hidden_long_holders",
                json!(
                    hops.iter()
                        .map(|hop| hop.hidden_long_holders)
                        .sum::<usize>()
                ),
            ),
            ("long_names", json!(self.report.graph.long_names)),
            (
                "long_import_names",
                json!(self.report.graph.long_import_names),
            ),
            ("offset_hidden", json!(self.page.start)),
            ("limit_hidden", json!(self.page.total - self.page.end)),
        ]
        .into_iter()
        .map(|(key, value)| (key.into(), value))
        .collect()
    }

    fn notices(&self, served: &Served) -> Vec<String> {
        let counters = self.coverage_counts();
        let mut notices = self
            .report
            .shared_notices(self.report.coverage_marker(&counters));
        if self.page.start > 0 || self.page.end < self.page.total {
            let offset = self.page.start;
            let limit = self.page.total - self.page.end;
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
        if !self.found() {
            let macro_notes = self.view.macro_notes(self.report.graph, false);
            if self.report.check.complete || macro_notes.iter().any(Option::is_some) {
                let mut miss = self.miss();
                for note in macro_notes.into_iter().flatten() {
                    miss.push_str("; ");
                    miss.push_str(&note);
                }
                notices.push(miss);
            }
            if let Some(notice) = self.local_function_notice() {
                notices.push(notice);
            }
        }
        notices
    }

    fn miss(&self) -> String {
        let files = self.report.graph.files.len();
        let file_unit = counted_form(files == 1, "file", "files");
        let definitions = self.report.graph.definitions;
        let definition_unit = counted_form(definitions == 1, "definition", "definitions");
        match self.view {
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
                let kept = self.report.check.seed_loss.kept;
                if kept == 0 {
                    format!("0 top-level declarations in {path}")
                } else {
                    let unit = counted_form(kept == 1, "declaration", "declarations");
                    format!("no use of {kept} top-level {unit} in {path}")
                }
            }
            View::Path(flags, _) => {
                let from = self.report.graph.from_definitions;
                let from_unit = counted_form(from == 1, "definition", "definitions");
                format!(
                    "no chain from \"{}\" to \"{}\" within {MAX_DEPTH} hops in {files} parsed {file_unit} ({from} {from_unit} and {definitions} {definition_unit})",
                    escape_text(flags.from),
                    escape_text(flags.to)
                )
            }
        }
    }

    /// Explain the holder rule on a path miss even if coverage is incomplete.
    /// Count only function variables inside blocks, not nested function declarations.
    fn local_function_notice(&self) -> Option<String> {
        let View::Path(flags, _) = self.view else {
            return None;
        };
        let locals = self.report.graph.from_local_definitions;
        if locals == 0 {
            return None;
        }
        let from = self.report.graph.from_definitions;
        let name = escape_text(flags.from);
        let kind = counted_form(
            locals == 1,
            "is a function variable inside a block",
            "are function variables inside blocks",
        );
        let owner = counted_form(
            locals == 1,
            "its calls show under the function or class around it",
            "their calls show under the function or class around them",
        );
        Some(format!(
            "{locals} of {from} definitions of \"{name}\" {kind}; {owner}, or at file scope"
        ))
    }

    /// Append only the notices that depend on the walk.
    fn coverage_counts(&self) -> Vec<String> {
        let graph = self.report.graph;
        let mut counts = self.report.coverage_counts();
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
        counts
    }
}

/// Report the text cut in the same unit as the rows that it hides.
fn text_cut(shown: usize, total: usize, unit: &str, remedy: &str) -> Option<String> {
    elision_marker_with_remedy(shown, total, unit, remedy)
        .map(|marker| format!("{marker} ({} hidden by the text limit)\n", total - shown))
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
