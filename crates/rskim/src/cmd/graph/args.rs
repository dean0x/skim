//! The closed grammar for `skim graph`.

use std::path::Path;

use super::super::search::args::{MAX_LIMIT, UsageError, is_bare_identifier, parse_number};
use super::super::search::scan::MAX_NAME_BYTES;
use super::complete::MAX_REREAD_CANDIDATES_PER_FILE;
use super::walk::MAX_CHAINS_COUNTED;

const DEFAULT_DEPTH: usize = 1;
pub(super) const MAX_DEPTH: usize = 3;
const DEFAULT_LIMIT: usize = 100;

pub(super) const COMPLETE_RULE: &str = concat!(
    "complete is false when a walk bound or a holder name above 256 bytes hides an edge, or when an admitted code file was not parsed and a contained re-read of that file finds a whole-word match of an expanded name. ",
    "A parsed file whose tree has a syntax error keeps its edges, and it is read again in the same way. ",
    "A failed re-read, a file that is now left out, a re-read above its byte bound, a name set above its pattern bound, or a matcher that does not compile counts as a match. ",
    "An admitted code file is a file in the universe whose language has a call grammar. ",
    "Other files and universe left-out files are outside complete."
);

pub(super) const IMPACT_PATH_RULE: &str = concat!(
    "For impact PATH, complete is also false when the seed set of PATH is not verified: ",
    "the seed bound cuts a seed, a seed name above 256 bytes is dropped, the declaration scan of PATH is truncated or has a syntax error, ",
    "or PATH changes or leaves the universe between the seed read and the graph read."
);

/// State which omissions can change the cycles coverage verdict.
pub(super) const CYCLES_COMPLETE_RULE: &str = concat!(
    "complete is false when an admitted TypeScript, JavaScript or Python file was not parsed, or has a syntax error, and a contained re-read of that file finds the whole word import or export; or when a specifier or edge bound hides an edge, or a specifier above 256 bytes is dropped. ",
    "A failed re-read, a file that is now left out, a re-read above its byte bound, an overlap candidate cap, or a matcher that does not compile counts as a match. ",
    "Specifiers that the resolver does not resolve, the import forms it does not read, universe left-out files and code files of other languages are outside complete."
);

#[derive(Debug)]
pub(super) enum Action<'a> {
    Help,
    Callers(CallerFlags<'a>),
    Impact(ImpactFlags<'a>),
    Path(PathFlags<'a>),
    Cycles(CyclesFlags<'a>),
}

/// Cycles accepts no name or walk controls.
#[derive(Debug)]
pub(super) struct CyclesFlags<'a> {
    pub(super) root: Option<&'a Path>,
    pub(super) json: bool,
}

#[derive(Debug)]
pub(super) struct CallerFlags<'a> {
    pub(super) name: &'a str,
    pub(super) depth: usize,
    pub(super) limit: usize,
    pub(super) offset: u32,
    pub(super) root: Option<&'a Path>,
    pub(super) json: bool,
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Target<'a> {
    Name(&'a str),
    Path(&'a str),
}

#[derive(Debug)]
pub(super) struct ImpactFlags<'a> {
    pub(super) target: Target<'a>,
    pub(super) depth: usize,
    pub(super) limit: usize,
    pub(super) offset: u32,
    pub(super) root: Option<&'a Path>,
    pub(super) json: bool,
}

#[derive(Debug)]
pub(super) struct PathFlags<'a> {
    pub(super) from: &'a str,
    pub(super) to: &'a str,
    pub(super) root: Option<&'a Path>,
    pub(super) json: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Callers,
    Impact,
    Path,
    Cycles,
}

impl Operation {
    /// Path and cycles return fixed results instead of configurable pages.
    fn fixed_result(self) -> Option<&'static str> {
        match self {
            Self::Callers | Self::Impact => None,
            Self::Path => Some("path"),
            Self::Cycles => Some("cycles"),
        }
    }
}

pub(super) fn parse_flags(args: &[String]) -> Result<Action<'_>, UsageError> {
    let Some((op, rest)) = args.split_first() else {
        return Ok(Action::Help);
    };
    match op.as_str() {
        "-h" | "--help" => Ok(Action::Help),
        "callers" => parse_query(Operation::Callers, rest),
        "impact" => parse_query(Operation::Impact, rest),
        "path" => parse_query(Operation::Path, rest),
        "cycles" => parse_query(Operation::Cycles, rest),
        _ => Err(UsageError::new("unknown operation; run skim graph --help")),
    }
}

fn parse_query(op: Operation, args: &[String]) -> Result<Action<'_>, UsageError> {
    let mut args = args.iter().map(String::as_str);
    let mut flags_open = true;
    let mut first = None;
    let mut second = None;
    let mut depth = DEFAULT_DEPTH;
    let mut limit = DEFAULT_LIMIT;
    let mut offset = 0;
    let mut root = None;
    let mut json = false;

    while let Some(arg) = args.next() {
        if !flags_open || !arg.starts_with('-') {
            match (op, first, second) {
                (Operation::Cycles, _, _) => {
                    return Err(UsageError::new("cycles takes no positional arguments"));
                }
                (Operation::Impact, None, _) => first = Some(arg),
                (_, None, _) => first = Some(parse_name(arg)?),
                (Operation::Callers, _, _) => {
                    return Err(UsageError::new("callers takes one NAME"));
                }
                (Operation::Impact, _, _) => {
                    return Err(UsageError::new("impact takes one NAME or PATH"));
                }
                (Operation::Path, _, None) => second = Some(parse_name(arg)?),
                (Operation::Path, _, Some(_)) => {
                    return Err(UsageError::new("path takes two names: A B"));
                }
            }
            continue;
        }
        match arg {
            "--" => flags_open = false,
            "-h" | "--help" => return Ok(Action::Help),
            "--json" => json = true,
            _ => {
                let (flag, attached) = arg
                    .split_once('=')
                    .map_or((arg, None), |(flag, value)| (flag, Some(value)));
                let mut value = || {
                    attached
                        .or_else(|| args.next().filter(|v| !v.starts_with("--") && *v != "-h"))
                        .filter(|v| !v.is_empty())
                        .ok_or_else(|| UsageError::new(format!("{flag} needs a value")))
                };
                // Each bound fits the destination integer type.
                match flag {
                    "--depth" | "--limit" | "--offset" if let Some(op) = op.fixed_result() => {
                        return Err(UsageError::new(format!("{flag} does not apply to {op}")));
                    }
                    "--depth" => {
                        depth = parse_number(flag, value()?, 1, MAX_DEPTH as u64)? as usize
                    }
                    "--limit" => {
                        limit = parse_number(flag, value()?, 1, MAX_LIMIT as u64)? as usize
                    }
                    "--offset" => offset = parse_number(flag, value()?, 0, u32::MAX.into())? as u32,
                    "--root" => root = Some(Path::new(value()?)),
                    "--json" | "--help" | "-h" => {
                        return Err(UsageError::new(format!("{flag} takes no value")));
                    }
                    _ => {
                        return Err(UsageError::new(format!(
                            "unknown flag {flag:?}; run skim graph --help"
                        )));
                    }
                }
            }
        }
    }
    match op {
        Operation::Cycles => Ok(Action::Cycles(CyclesFlags { root, json })),
        Operation::Callers => Ok(Action::Callers(CallerFlags {
            name: first.ok_or_else(|| UsageError::new("callers needs one NAME"))?,
            depth,
            limit,
            offset,
            root,
            json,
        })),
        Operation::Impact => Ok(Action::Impact(ImpactFlags {
            target: parse_impact_target(
                first.ok_or_else(|| UsageError::new("impact needs one NAME or PATH"))?,
            )?,
            depth,
            limit,
            offset,
            root,
            json,
        })),
        Operation::Path => {
            let (Some(from), Some(to)) = (first, second) else {
                return Err(UsageError::new("path needs two names: A B"));
            };
            if from == to {
                // A bare identifier can contain $, but cannot contain a quote.
                let quote = if from.contains('$') { "'" } else { "" };
                return Err(UsageError::new(format!(
                    "path needs two different names; run skim graph callers {quote}{from}{quote} --depth {MAX_DEPTH}"
                )));
            }
            Ok(Action::Path(PathFlags {
                from,
                to,
                root,
                json,
            }))
        }
    }
}

fn parse_name(name: &str) -> Result<&str, UsageError> {
    if name.ends_with('!') {
        return Err(UsageError::new(
            "drop the ! from NAME; macro calls are listed with namespace macro",
        ));
    }
    if name.len() > MAX_NAME_BYTES || !is_bare_identifier(name) {
        return Err(UsageError::new(format!(
            "NAME must be a bare identifier of at most {MAX_NAME_BYTES} bytes"
        )));
    }
    Ok(name)
}

fn parse_impact_target(arg: &str) -> Result<Target<'_>, UsageError> {
    if arg.starts_with("./") || !is_bare_identifier(arg) {
        return Ok(Target::Path(arg));
    }
    if arg.len() > MAX_NAME_BYTES {
        return Err(UsageError::new(format!(
            "NAME exceeds the {MAX_NAME_BYTES}-byte limit"
        )));
    }
    Ok(Target::Name(arg))
}

pub(super) fn help_text() -> String {
    let max_offset = u32::MAX;
    format!(
        "\
skim graph — Find calls, uses and import cycles

USAGE:
    skim graph callers NAME [--depth N] [--limit N] [--offset N] [--json] [--root DIR]
    skim graph impact NAME|PATH [--depth N] [--limit N] [--offset N] [--json] [--root DIR]
    skim graph path A B [--json] [--root DIR]
    skim graph cycles [--json] [--root DIR]
    skim graph -h | --help

OPERATIONS:
    callers NAME  List calls of NAME.
    impact NAME   List calls, references and imports of NAME.
    path A B      Find one shortest call chain within {MAX_DEPTH} hops. A and B must differ.
                  Ties go to the first sequence of (path, line) pairs from A. Skim counts up to {MAX_CHAINS_COUNTED} shortest chains in total.
                  Calls in the value of a function variable inside a block show under the function or class that holds them, never under the variable, or at file scope.
                  If no chain starts at A and A has a function variable inside a block, Skim prints a notice.
    cycles        List static import cycles in TypeScript, JavaScript and Python.

FLAGS (--depth, --limit and --offset apply only to callers and impact):
    --depth N     Walk 1 to {MAX_DEPTH} hops (default {DEFAULT_DEPTH}).
    --limit N     List 1 to {MAX_LIMIT} edges (default {DEFAULT_LIMIT}).
    --offset N    Skip 0 to {max_offset} edges (default 0).
    --json        Print one JSON object.
    --root DIR    Set the root. A subfolder covers that subtree only.
    -h, --help    Show this help.
    --            End flags.

NAME is a bare identifier of at most {MAX_NAME_BYTES} bytes. Omit ! for macro names.
Constructor calls (new, object creation) count as calls.
A call between files is name_only. The call and use walks do not resolve imports or types.
Skim skips qualified C++ calls such as ns::f() and template calls such as f<int>().
Skim also skips scoped Java constructors such as new a.B() and C# generic calls such as F<int>().
These forms are outside complete.
In Rust, callers, impact and path also read a plain item in a brace macro block (for example, cfg_rt! {{ }}).
Skim expands no macro.
Skim includes tracked hidden and secret-bearing files. Their lines can print.
Universe left-out files are counted separately.

IMPACT:
    skim graph impact target --depth 2
    skim graph impact src/lib.rs --depth 2
    A bare identifier selects NAME. Other arguments select PATH.
    PATH is UTF-8 text relative to the graph root. Use ./ to force PATH.
    Use -- before a PATH that starts with a dash.
    PATH selects top-level declarations in one listed code file.
    Barrel re-exports, anonymous default exports and members are not seeds.
    Run impact NAME for a member.
    PATH impact does not list the files that import PATH.
    Two symbols with the same name both count.
    Only callable holders start the next hop.
    The walk stops at file scope or at a non-callable holder, such as a class or struct body.
    Use rows omit self, this, crate and predefined types.
    Use caps drop references and imports, not calls. Later files can use any allowance that remains.
    At walk bounds, hop-one calls take priority over references and imports. Page order does not change.
    JSON counts use-cut files in parse.files, not parse.unparsed. See bounds.class_a for counts by reason.
    Test marks use only file paths.
    An overlap candidate cap in the re-read also counts as a match.

Read complete in the JSON; the text view prints it as the last stdout line.
{COMPLETE_RULE}
{IMPACT_PATH_RULE}
A use cut also makes complete false. Skim re-reads the affected file for the coverage report. If the file also has a syntax error, Skim reads it once and reports both reasons.
A re-read checks at most {MAX_REREAD_CANDIDATES_PER_FILE} overlap candidates per file.
Above that bound, Skim counts the file as a match and reports the file count.
File counts that do not balance also make complete false.

CYCLES:
    cycles prints paths only. It does not print import specifiers or source lines.
    An edge joins parsed files of the same language family inside the root.
    TypeScript and JavaScript resolve ./ and ../ imports and re-exports, including
    side-effect imports, export * as and TypeScript import x = require().
    Skim tries the literal path, extension swaps, file suffixes, then index files.
    A statement-level type token gives type. Inline {{ type X }} stays value.
    Bare specifiers, tsconfig paths and package exports do not resolve.
    require() and dynamic import() give no edge.
    Python resolves import and from statements. Skim tries modules before packages
    and .py before .pyi. Absolute imports can also resolve under src/.
    Relative dots start at the importer's folder. No probe goes above the root.
    from pkg import name resolves the module only. from . import name tries the
    submodule first, then the package. No implicit parent package edges exist.
    importlib, __import__, exec, string imports and from __future__ give no edge.
    Python imports in function bodies are local. In the true branch of an if with
    TYPE_CHECKING or X.TYPE_CHECKING, they are type_checking unless local applies.
    An elif or else branch restores the outer kind. Other imports give load.
    Other guard forms do not give type_checking. A try or class adds no guard.
    load_time is true if value and load edges alone form a cycle in the group.
    {CYCLES_COMPLETE_RULE}

EXIT CODES:
    0    Found a call, chain, use or import cycle, or showed help.
    1    No call, chain, use or import cycle found. Check complete.
    2    Usage error, invalid root, unreadable repository, or Skim cannot write the result.
    141  The stdout pipe closed (Unix)."
    )
}

#[cfg(test)]
#[path = "args_tests.rs"]
#[allow(clippy::unwrap_used)]
mod tests;
