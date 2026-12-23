//! Frozen commands and metadata from scoreboard/rivals/pins-transcript.md.

use std::{ffi::OsString, path::Path, process::Command};

use anyhow::{Result, ensure};
use serde_json::json;

use super::{
    sandbox::AST_GREP_CONFIG,
    tasks::identifier,
    tools::{ToolArm, VerifiedSkim, VerifiedTool},
};
use crate::scoreboard::{golden::hex_sha256, runner::text_args};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, clap::ValueEnum)]
pub enum Arm {
    Skim,
    Rg,
    AstGrep,
    Probe,
    Fff,
}

pub(super) const FFF_PROTOCOL_VERSION: &str = "2025-06-18";
pub(super) const FFF_CALL_ID: u32 = 2;
pub(super) const FFF_PAGE_LIMIT: usize = 200;

const NATIVE_ORDER: &str = "native order";
const RG_ORDER: &str = "rg --sort=path order";
pub(super) const SKIM_HOLDER_LIMIT: &str = "Read [top] as module scope. If the frozen holder is top or the role oracle finds a declaration named top in the file, count the holder row as n/a (ambiguous top label).";
const SKIM_NOTES: &[&str] = &[SKIM_HOLDER_LIMIT];
const PROBE_NOTES: &[&str] = &[
    "Keep native order for probe search. Sort probe grep in rg path order.",
    "Strip only the canonical clone root plus / from absolute paths. Reject other absolute paths, parent components, and paths outside the universe.",
    "Use the arm environment plus only PROBE_SKIP_PROJECT_CONFIG=1.",
    "Probe follows links. A result outside the text universe makes the trial an arm error.",
    "Probe grep uses sorted records for budget prefixes. Each record retains its original bytes. Probe search uses physical stdout prefixes.",
];

const FFF_NOTES: &[&str] = &[
    "Keep native order: frecency and git recency rank files, then declarations come first. Do not open a frecency DB.",
    "fff is INFO only. Clash and no-answer are not supported.",
    "Run with --no-update-check --no-watch at the clone root. Use scratch HOME and XDG paths.",
    "Send initialize (2025-06-18), notifications/initialized and one tools/call for grep. Use mode:literal and context:0.",
    "Use definitions_only:true for lookup and maxResults:200 for multi. Literal mode uses a case-sensitive substring match.",
    "Score the zero-hit fallback as the answer, with any reference or fuzzy sites it returns.",
    "Read one page: at most 30 lines for lookup and 200 lines for multi. Do not follow a cursor.",
    "Count only the result text for the budget, not the JSON-RPC frames.",
];

impl Arm {
    pub const ALL: [Self; 5] = [Self::Skim, Self::Rg, Self::AstGrep, Self::Probe, Self::Fff];

    #[must_use]
    pub const fn supports(self, class: Class) -> bool {
        !matches!((self, class), (Self::Fff, Class::Clash | Class::NoAnswer))
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Skim => "skim",
            Self::Rg => ToolArm::Rg.name(),
            Self::AstGrep => ToolArm::AstGrep.name(),
            Self::Probe => ToolArm::Probe.name(),
            Self::Fff => ToolArm::Fff.name(),
        }
    }

    #[must_use]
    pub const fn capabilities(self) -> Capabilities {
        Capabilities {
            span: matches!(self, Self::Skim | Self::AstGrep | Self::Probe),
            holder: matches!(self, Self::Skim),
            assignment: matches!(self, Self::Skim),
        }
    }

    #[must_use]
    pub const fn order(self) -> &'static str {
        match self {
            Self::Skim | Self::AstGrep => NATIVE_ORDER,
            Self::Rg => RG_ORDER,
            Self::Probe => PROBE_NOTES[0],
            Self::Fff => FFF_NOTES[0],
        }
    }

    #[must_use]
    pub const fn notes(self) -> &'static [&'static str] {
        match self {
            Self::Probe => PROBE_NOTES,
            Self::Fff => FFF_NOTES,
            Self::Skim => SKIM_NOTES,
            Self::Rg | Self::AstGrep => &[],
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Class {
    // Match the lexical order of the report labels for stable task row order.
    Clash,
    Lookup,
    Multi,
    NoAnswer,
}
impl Class {
    pub const ALL: [Self; 4] = [Self::Lookup, Self::Multi, Self::Clash, Self::NoAnswer];
}

impl From<&super::tasks::Truth<'_>> for Class {
    fn from(truth: &super::tasks::Truth<'_>) -> Self {
        use super::tasks::Truth;
        match truth {
            Truth::Lookup { .. } => Self::Lookup,
            Truth::Multi { .. } => Self::Multi,
            Truth::Clash { .. } => Self::Clash,
            Truth::NoAnswer(_) => Self::NoAnswer,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Language {
    Rust,
    Python,
    TypeScript,
}
impl Language {
    pub const ALL: [Self; 3] = [Self::Rust, Self::Python, Self::TypeScript];
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Rust => "Rust",
            Self::Python => "Python",
            Self::TypeScript => "TypeScript",
        }
    }
}

#[derive(Debug, Default, Eq, PartialEq)]
pub struct Capabilities {
    pub span: bool,
    pub holder: bool,
    pub assignment: bool,
}

/// A task contributes only an identifier and a language from the closed set.
pub struct Invocation<'a> {
    arm: Arm,
    class: Class,
    lang: Language,
    query: &'a str,
}

/// A command can only start from a private binary copy.
pub enum VerifiedArm<'a, 's> {
    Skim(&'a VerifiedSkim<'s>),
    Rival(&'a VerifiedTool<'s>),
}

impl<'a> Invocation<'a> {
    #[must_use = "reject an invalid task query"]
    pub fn new(arm: Arm, class: Class, lang: Language, query: &'a str) -> Result<Self> {
        ensure!(arm.supports(class), "unsupported arm class");
        ensure!(identifier(query), "invalid arm query");
        Ok(Self {
            arm,
            class,
            lang,
            query,
        })
    }

    #[must_use]
    pub const fn arm(&self) -> Arm {
        self.arm
    }
    #[must_use]
    pub const fn class(&self) -> Class {
        self.class
    }
    #[must_use]
    pub const fn query(&self) -> &str {
        self.query
    }

    #[must_use = "check the binary identity before spawn"]
    pub fn command(&self, binary: VerifiedArm<'_, '_>, clone_root: &Path) -> Result<Command> {
        ensure!(clone_root.is_absolute(), "clone root must be absolute");
        let (mut command, config) = match binary {
            VerifiedArm::Skim(skim) if self.arm == Arm::Skim => {
                (skim.command(clone_root)?, OsString::new())
            }
            VerifiedArm::Rival(tool) if self.arm.name() == tool.arm().name() => (
                tool.command(clone_root)?,
                tool.trial_config()?.into_os_string(),
            ),
            _ => anyhow::bail!("arm binary mismatch"),
        };
        command.args(self.argv(clone_root, Path::new(&config)));
        Ok(command)
    }

    fn argv(&self, root: &Path, config: &Path) -> Vec<OsString> {
        build_argv(self.arm, self.class, self.lang, self.query, root, config)
    }

    /// Send three newline-delimited MCP messages for an fff trial.
    #[must_use]
    pub fn stdin(&self) -> Option<Vec<u8>> {
        build_stdin(self.arm, self.class, self.query)
    }

    /// Hash the same argv and stdin builders with fixed placeholders. Include
    /// the generated rule and config, but not the name or machine paths.
    #[must_use]
    pub fn template_sha256(&self) -> String {
        let args = build_argv(
            self.arm,
            self.class,
            self.lang,
            "RIVALS_NAME",
            Path::new("ROOT"),
            Path::new("CONFIG"),
        );
        let mut bytes = Vec::new();
        for arg in [OsString::from(self.arm.name())].into_iter().chain(args) {
            bytes.extend_from_slice(arg.as_encoded_bytes());
            bytes.push(0);
        }
        if self.arm == Arm::AstGrep {
            bytes.extend_from_slice(AST_GREP_CONFIG);
        }
        if let Some(stdin) = build_stdin(self.arm, self.class, "RIVALS_NAME") {
            bytes.extend_from_slice(&stdin);
        }
        hex_sha256(&bytes)
    }
}

fn build_stdin(arm: Arm, class: Class, query: &str) -> Option<Vec<u8>> {
    let arguments = match (arm, class) {
        (Arm::Fff, Class::Lookup) => json!({
            "query": query, "mode": "literal", "context": 0, "definitions_only": true,
        }),
        (Arm::Fff, Class::Multi) => json!({
            "query": query, "mode": "literal", "context": 0, "maxResults": FFF_PAGE_LIMIT,
        }),
        _ => return None,
    };
    let init = json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": FFF_PROTOCOL_VERSION, "capabilities": {},
            "clientInfo": {"name": "rivals", "version": "1"},
        },
    });
    let ready = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    let call = json!({"jsonrpc": "2.0", "id": FFF_CALL_ID, "method": "tools/call", "params": {
        "name": "grep", "arguments": arguments,
    }});
    Some(format!("{init}\n{ready}\n{call}\n").into_bytes())
}

fn build_argv(
    arm: Arm,
    class: Class,
    lang: Language,
    query: &str,
    root: &Path,
    config: &Path,
) -> Vec<OsString> {
    let tokens = |args: &[&str]| args.iter().map(OsString::from).collect::<Vec<_>>();
    match (arm, class) {
        (Arm::Skim, Class::Lookup) => text_args(root, query, &["--def".into()]),
        (Arm::Skim, _) => text_args(root, query, &[]),
        (Arm::Rg, _) => tokens(&[
            "--no-config",
            "--sort=path",
            "--threads=1",
            "--json",
            "--hidden",
            "--glob",
            "!.git",
            "--word-regexp",
            "--fixed-strings",
            "--",
            query,
            ".",
        ]),
        (Arm::AstGrep, _) => {
            let subcommand = if class == Class::Lookup {
                "scan"
            } else {
                "run"
            };
            let mut args = tokens(&[subcommand, "-c"]);
            args.push(config.as_os_str().into());
            args.extend(tokens(&["--threads", "1", "--json=stream"]));
            if class == Class::Lookup {
                args.push(format!("--inline-rules={}", lookup_rule(lang, query)).into());
            } else {
                args.extend(tokens(&[
                    "--lang",
                    lang.name(),
                    &format!("--pattern={query}"),
                ]));
            }
            args.extend(tokens(&["--", "."]));
            args
        }
        (Arm::Probe, Class::Clash) => tokens(&[
            "grep",
            "--line-number",
            "--color=never",
            "--",
            &format!(r"\b{query}\b"),
            ".",
        ]),
        (Arm::Probe, _) => tokens(&[
            "search",
            "--exclude-filenames",
            "--exact",
            "--reranker=bm25",
            "--allow-tests",
            "--no-merge",
            if class == Class::Lookup {
                "--format=plain"
            } else {
                "--format=outline"
            },
            "--",
            query,
            ".",
        ]),
        (Arm::Fff, _) => tokens(&["--no-update-check", "--no-watch"]),
    }
}

// Declaration alternatives from rskim-oracle/queries/roles/definition.*.scm.
const RUST_KINDS: &[&str] = &[
    "function_item",
    "function_signature_item",
    "struct_item",
    "enum_item",
    "union_item",
    "trait_item",
    "type_item",
    "const_item",
    "static_item",
    "mod_item",
    "macro_definition",
    "enum_variant",
    "field_declaration",
];
const PYTHON_KINDS: &[&str] = &["function_definition", "class_definition"];
const TS_KINDS: &[&str] = &[
    "function_declaration",
    "generator_function_declaration",
    "function_signature",
    "class_declaration",
    "abstract_class_declaration",
    "interface_declaration",
    "type_alias_declaration",
    "enum_declaration",
    "method_definition",
];

/// Use the oracle's definition scope for TypeScript variables. Inside a block,
/// match only a direct function value, not a function inside another expression.
fn lookup_rule(lang: Language, query: &str) -> String {
    let kinds = match lang {
        Language::Rust => RUST_KINDS,
        Language::Python => PYTHON_KINDS,
        Language::TypeScript => TS_KINDS,
    };
    let mut any: Vec<_> = kinds.iter().map(|kind| json!({ "kind": kind })).collect();
    if lang == Language::TypeScript {
        any.push(json!({
            "all": [
                { "kind": "variable_declarator" },
                { "any": [
                    { "not": { "inside": { "kind": "statement_block", "stopBy": "end" } } },
                    { "has": { "field": "value", "any": [
                        { "kind": "arrow_function" },
                        { "kind": "function_expression" },
                        { "kind": "generator_function" }
                    ] } }
                ] }
            ]
        }));
    }
    // JSON also serves as YAML. Serialize the escaped regex as data.
    json!({ "id": "rivals-lookup", "language": lang.name(), "severity": "warning", "message": "Declaration", "rule": { "all": [{ "any": any }, { "has": { "field": "name", "regex": format!("^{}$", regex::escape(query)) } }] } }).to_string()
}

#[cfg(test)]
#[path = "arms_tests.rs"]
mod tests;
