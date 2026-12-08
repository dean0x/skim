//! Signatures mode transformation
//!
//! ARCHITECTURE: Extract ONLY function/method signatures.
//!
//! Token reduction target: 85-92%

use crate::transform::minimal::MAX_AST_DEPTH;
use crate::transform::structure::extract_markdown_headers_with_spans;
use crate::transform::truncate::NodeSpan;
use crate::transform::utils::{
    ExportContext, FunctionNodeTypes, prepend_inline_prefix, to_static_node_kind,
};
use crate::{Language, Result, SkimError, TransformConfig};
use std::cell::OnceCell;
use tree_sitter::{Node, Tree};

/// Maximum number of signatures to prevent memory exhaustion
const MAX_SIGNATURES: usize = 10_000;

/// Transform to signatures-only
///
/// # What to Keep
///
/// - Function/method signatures ONLY
/// - No function bodies
/// - No class bodies
/// - No comments
///
/// # What to Remove
///
/// - ALL implementation code
/// - Class bodies (keep class name + method signatures)
/// - Type implementations
/// - Comments
///
/// # Implementation Strategy
///
/// Extract only callable signatures, one per line.
/// More aggressive than structure mode - no bodies at all.
#[cfg(test)]
#[allow(dead_code)] // Convenience wrapper available for tests
pub(crate) fn transform_signatures(
    source: &str,
    tree: &Tree,
    language: Language,
    config: &TransformConfig,
) -> Result<String> {
    let (text, _spans) = transform_signatures_with_spans(source, tree, language, config)?;
    Ok(text)
}

/// Transform to signatures-only and return NodeSpan metadata for truncation
pub(crate) fn transform_signatures_with_spans(
    source: &str,
    tree: &Tree,
    language: Language,
    config: &TransformConfig,
) -> Result<(String, Vec<NodeSpan>)> {
    let (text, spans, _line_map) =
        transform_signatures_with_spans_and_line_map(source, tree, language, config)?;
    Ok((text, spans))
}

/// Transform to signatures-only, returning NodeSpan metadata AND a source line map.
///
/// The source line map maps each output line index to the 1-indexed source line
/// where that signature begins. Multi-line signatures map all their output lines
/// to consecutive source lines starting from the signature's start line.
///
/// # Design Decision (AC-18)
/// Signatures mode annotates each signature with the source line where its
/// text starts: the node row, or the owner row of a named function value
/// (#679, [`signature_start`]). Multi-line signatures get consecutive source
/// line numbers from their start line.
pub(crate) fn transform_signatures_with_spans_and_line_map(
    source: &str,
    tree: &Tree,
    language: Language,
    _config: &TransformConfig,
) -> Result<(String, Vec<NodeSpan>, Vec<usize>)> {
    // ARCHITECTURE: Markdown signatures mode extracts ALL headers (H1-H6)
    if language == Language::Markdown {
        let (text, spans, line_map) = extract_markdown_headers_with_spans(source, tree, 1, 6)?;
        return Ok((text, spans, line_map));
    }

    // ARCHITECTURE: JSON is handled by Strategy Pattern in Language::transform_source()
    // and never reaches this code path.
    let node_types = get_signature_node_types(language).ok_or_else(|| {
        SkimError::ParseError(format!(
            "Language {:?} does not support tree-sitter signature transformation",
            language
        ))
    })?;

    let mut signatures: Vec<(String, &'static str, usize)> = Vec::new();
    collect_signatures_with_kinds_and_lines(
        tree.root_node(),
        source,
        &node_types,
        &mut signatures,
        0,
        SignatureContext {
            export: ExportContext::for_language(language),
            declarator: None,
        },
    )?;

    // Signature count over the cap: a legitimate but very large file, not an
    // attack. Signal a complexity limit so the dispatcher degrades to a lossless
    // raw passthrough instead of failing the command. (#317)
    if signatures.len() > MAX_SIGNATURES {
        return Err(SkimError::ComplexityLimit {
            what: "signatures",
            count: signatures.len(),
            max: MAX_SIGNATURES,
        });
    }

    // Build text, spans, and source line map
    let mut spans = Vec::with_capacity(signatures.len());
    let mut source_line_map: Vec<usize> = Vec::new();
    let mut current_output_line = 0;

    let texts: Vec<String> = signatures
        .into_iter()
        .map(|(sig, kind, source_start_line)| {
            let line_count = sig.lines().count().max(1);
            // ADR-011 source-space marker counts: the signature text is a
            // slice of source after an optional one-line export or keyword prefix.
            // The prefix adds no line. The span and map cover `line_count`
            // consecutive lines from `source_start_line` (1-based; the span is 0-based).
            // The body stays outside the span, so gap and end markers count its lines.
            let source_first_line = source_start_line.saturating_sub(1);
            spans.push(NodeSpan::with_source(
                current_output_line..current_output_line + line_count,
                kind,
                source_first_line..source_first_line.saturating_add(line_count),
            ));
            // Map each output line to consecutive source lines from source_start_line
            for i in 0..line_count {
                source_line_map.push(source_start_line + i);
            }
            current_output_line += line_count;
            sig
        })
        .collect();

    Ok((texts.join("\n"), spans, source_line_map))
}

// BEGIN SIGNATURE CONTEXT

#[derive(Clone, Copy)]
struct SignatureContext<'tree, 'walk> {
    export: ExportContext<'tree>,
    declarator: Option<(usize, &'walk DeclarationKeyword<'tree>)>,
}

/// Recursively collect function/method signatures with node kind AND source start line.
///
/// The source start line is the 1-indexed row where the signature text starts:
/// the node row, or the owner row of a named function value ([`signature_start`]).
fn collect_signatures_with_kinds_and_lines<'tree>(
    node: Node<'tree>,
    source: &str,
    node_types: &SignatureNodeTypes,
    signatures: &mut Vec<(String, &'static str, usize)>,
    depth: usize,
    context: SignatureContext<'tree, '_>,
) -> Result<()> {
    // SECURITY: Prevent stack overflow from deeply nested or malicious input
    if depth > MAX_AST_DEPTH {
        return Err(SkimError::ParseError(format!(
            "Maximum AST depth exceeded: {} (possible malicious input)",
            MAX_AST_DEPTH
        )));
    }

    let kind = node.kind();

    if is_signature_node(kind, node_types)
        && let Some(start) = signature_start(node)
        && let Some(text) = extract_signature(node, source, start.start_byte())?
    {
        let prefix = match context.declarator {
            Some((id, keyword)) if start.id() == id => keyword.text(source),
            _ if start == node => context.export.prefix(),
            _ => "",
        };
        let sig = prepend_inline_prefix(prefix, text);
        let static_kind = to_static_node_kind(kind);
        let source_start_line = start.start_position().row + 1;
        signatures.push((sig, static_kind, source_start_line));
    }

    let declaration_keyword = (context.export.is_enabled() && DECLARATION_KINDS.contains(&kind))
        .then(|| DeclarationKeyword {
            declaration: node,
            prefix: context.export.prefix(),
            text: OnceCell::new(),
        });
    let export_for_child = context.export.for_children(node, source);
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        let declarator = match &declaration_keyword {
            Some(keyword) => {
                (child.kind() == "variable_declarator").then_some((child.id(), keyword))
            }
            None => context.declarator,
        };
        collect_signatures_with_kinds_and_lines(
            child,
            source,
            node_types,
            signatures,
            depth + 1,
            SignatureContext {
                export: export_for_child(child),
                declarator,
            },
        )?;
    }

    Ok(())
}

/// Check if node is a signature-bearing node
fn is_signature_node(kind: &str, node_types: &SignatureNodeTypes) -> bool {
    kind == node_types.function
        || kind == node_types.method
        || kind == "arrow_function"
        || kind == "function_expression"
        || node_types.extra_function_kinds.contains(&kind)
}

/// TypeScript and JavaScript function values: nodes that get their name from
/// the code around them, not from their own text (#679).
const FUNCTION_VALUE_KINDS: [&str; 2] = ["arrow_function", "function_expression"];

/// The declarations that hold a `variable_declarator`. The text before the
/// first declarator is the keyword (`const`, `let`, `var`, `using`).
const DECLARATION_KINDS: [&str; 3] = [
    "lexical_declaration",
    "variable_declaration",
    "using_declaration",
];

/// The maximum number of wrapper calls between a function value and its
/// owner: `memo(forwardRef((p) => …))` has two.
const MAX_WRAPPER_CALLS: usize = 4;

/// The maximum number of dots in a wrapper callee (`a.b.c.d.e` has four).
const MAX_DOTTED_NAME_PARTS: usize = 4;

/// The node where the signature text starts, or `None` when `node` prints nothing.
///
/// # Design Decision (#679)
/// A TypeScript or JavaScript function value prints with the name from its owner, but without its body.
/// The owner can be a declarator (`const f = (a) =>`), a class field, an object key, an assignment or `export default`.
/// A class field prints without its decorators, like a method.
/// A function value with no owner (a callback, an IIFE or a returned function) prints nothing.
/// The walk still visits its body, so the named functions in it print.
///
/// A wrapped value (`const C = memo((p) => …)`) prints only if all three rules hold:
///
/// - The function is the first argument of each wrapper call.
/// - Each callee is a name or a dotted name (`memo`, `React.memo`).
/// - The outer call is the value of a top-level declarator or of `export default`.
///
/// Skim reads syntax, not types. A top-level `const ys = xs.map((x) => …)` also prints.
/// Inside a function body, a namespace or a class field, a wrapped value prints nothing.
///
/// # Export rule for signatures and types (#693)
///
/// | Language | Old rule (3.7.0) | Old reason | New rule |
/// |---|---|---|---|
/// | TypeScript and TSX (`.ts`, `.tsx`, `.mts`, `.cts`) | The slice starts at the declaration node, so `export`, `export default` and `declare` stay out. A function value keeps `export default` or `export =` if the slice starts at the export statement. | The old slice start caused this result. The project records no other reason. | If the export statement has the declaration in its `declaration` field, directly or through `declare`, the view keeps the export prefix. |
/// | JavaScript (`.js`, `.jsx`, `.mjs`, `.cjs`) | Same rule, without `declare`. | Same reason. | Same rule, without `declare`. Types mode keeps only class declarations in JavaScript. |
///
/// The prefix is `export`, `export default` or `export declare`. It goes on the declaration line, with one space between words.
/// For a named function value, the rule also applies to the declaration that holds its declarator.
/// Comments in the prefix and decorators before `export` stay out.
/// Types mode keeps a decorator after `export` in the class node: `export @Mid() class M` keeps `@Mid()`.
/// `@Pre() export class P` prints `export class P`.
/// Bare `declare` stays out: types mode prints `class DC` for `declare class DC`.
/// `export declare class K` keeps both keywords.
///
/// In both views, `export` is positive evidence only. A declaration without it can still be exported.
/// The views do not add `export` to `h` for `export { h }`, `export { h as k }`, `export default h;` or `export = h;`.
/// They do not add it for `export import` or CommonJS `module.exports = { h }`.
/// The pinned grammar treats `export` alone on a line before `function f` or `class C` as a separate statement.
/// The declaration line has no `export`, as in 3.7.0.
fn signature_start(node: Node) -> Option<Node> {
    if !FUNCTION_VALUE_KINDS.contains(&node.kind()) {
        return Some(node);
    }
    let owner = function_value_owner(node)?;
    match owner.kind() {
        "public_field_definition" | "field_definition" => {
            let mut cursor = owner.walk();
            owner
                .children(&mut cursor)
                .find(|c| c.kind() != "decorator" && c.kind() != "comment")
        }
        _ => Some(owner),
    }
}

/// Share the export prefix and keyword text across the declaration's declarators.
/// Scan the keyword tokens once, when the first signature needs them.
struct DeclarationKeyword<'tree> {
    declaration: Node<'tree>,
    prefix: &'static str,
    text: OnceCell<String>,
}

impl DeclarationKeyword<'_> {
    fn text(&self, source: &str) -> &str {
        self.text.get_or_init(|| {
            let mut cursor = self.declaration.walk();
            let tokens = self
                .declaration
                .children(&mut cursor)
                .take_while(|c| c.kind() != "variable_declarator")
                .filter(|c| !c.is_named())
                .filter_map(|c| source.get(c.byte_range()));
            let mut text = self.prefix.to_owned();
            let mut needs_space = !text.is_empty();
            for token in tokens {
                if needs_space {
                    text.push(' ');
                }
                text.push_str(token);
                needs_space = true;
            }
            text
        })
    }
}

// END SIGNATURE CONTEXT

/// The node that names the function value `node`, through at most
/// [`MAX_WRAPPER_CALLS`] wrapper calls. See [`signature_start`].
fn function_value_owner(node: Node) -> Option<Node> {
    let mut value = node;
    for _ in 0..=MAX_WRAPPER_CALLS {
        let parent = value.parent()?;
        if let Some(call) = wrapping_call(parent, value) {
            value = call;
            continue;
        }
        if !holds_as_value(parent, value) {
            return None;
        }
        let wrapped = value.id() != node.id();
        return (!wrapped || is_module_level(parent)).then_some(parent);
    }
    None
}

/// The call whose first argument is `value`, when `parent` is its argument list.
fn wrapping_call<'t>(parent: Node<'t>, value: Node<'t>) -> Option<Node<'t>> {
    if parent.kind() != "arguments" {
        return None;
    }
    let mut cursor = parent.walk();
    let first = parent
        .named_children(&mut cursor)
        .find(|c| c.kind() != "comment")?;
    if first.id() != value.id() {
        return None;
    }
    let call = parent.parent().filter(|c| c.kind() == "call_expression")?;
    let arguments = call.child_by_field_name("arguments")?;
    if arguments.id() != parent.id() {
        return None;
    }
    call.child_by_field_name("function")
        .is_some_and(is_dotted_name)
        .then_some(call)
}

/// True for a name (`memo`) or a dotted name (`React.memo`, `a.b.c`). Any
/// other callee holds code (a call chain, a curried call, a function), and its
/// text would go into the signature line.
fn is_dotted_name(callee: Node) -> bool {
    let mut node = callee;
    for _ in 0..=MAX_DOTTED_NAME_PARTS {
        match node.kind() {
            "identifier" => return true,
            "member_expression" => {
                let property_is_name = node
                    .child_by_field_name("property")
                    .is_some_and(|p| p.kind() == "property_identifier");
                match node.child_by_field_name("object") {
                    Some(object) if property_is_name => node = object,
                    _ => return false,
                }
            }
            _ => return false,
        }
    }
    false
}

/// True when `owner` is an owner kind and `value` is in its value field.
fn holds_as_value(owner: Node, value: Node) -> bool {
    let field = match owner.kind() {
        "variable_declarator"
        | "public_field_definition"
        | "field_definition"
        | "pair"
        | "export_statement" => "value",
        "assignment_expression" => "right",
        _ => return false,
    };
    owner
        .child_by_field_name(field)
        .is_some_and(|held| held.id() == value.id())
        // `export = value` has no `value` field: the value follows `=`.
        || (owner.kind() == "export_statement"
            && value.parent().is_some_and(|p| p.id() == owner.id())
            && value.prev_sibling().is_some_and(|p| p.kind() == "="))
}

/// True for `export default` and for a declarator of a module-level
/// declaration (also one behind `export`).
fn is_module_level(owner: Node) -> bool {
    let holder = match owner.kind() {
        "export_statement" => Some(owner),
        "variable_declarator" => owner.parent().map(|decl| {
            decl.parent()
                .filter(|p| p.kind() == "export_statement")
                .unwrap_or(decl)
        }),
        _ => None,
    };
    holder
        .and_then(|h| h.parent())
        .is_some_and(|p| p.kind() == "program")
}

/// Extract the source text from `start` up to the body of `node`.
fn extract_signature<'src>(
    node: Node,
    source: &'src str,
    start: usize,
) -> Result<Option<&'src str>> {
    // Find the body node
    let body_node = find_body_for_signature(node);

    let end_pos = if let Some(body) = body_node {
        // Extract everything before the body
        body.start_byte()
    } else {
        // No body found, use entire node
        node.end_byte()
    };

    // Validate byte ranges
    if end_pos < start || end_pos > source.len() {
        return Ok(None);
    }

    // Validate UTF-8 boundaries
    if !source.is_char_boundary(start) || !source.is_char_boundary(end_pos) {
        return Err(SkimError::ParseError(format!(
            "Invalid UTF-8 boundary at signature range [{}, {})",
            start, end_pos
        )));
    }

    let signature = source[start..end_pos].trim();

    // Skip empty signatures
    if signature.is_empty() {
        return Ok(None);
    }

    Ok(Some(signature))
}

/// Find body node for a function/method
///
/// An arrow function takes its `body` field, which is a block or an
/// expression, so an expression body is cut too (#679). Other kinds delegate
/// to the shared `find_body_child` in utils.rs.
fn find_body_for_signature(node: Node) -> Option<Node> {
    if node.kind() == "arrow_function" {
        return node.child_by_field_name("body");
    }
    crate::transform::utils::find_body_child(node)
}

/// Type alias: signatures mode reuses the shared FunctionNodeTypes struct from utils.
/// The factory function (get_signature_node_types) produces intentionally different
/// values than structure mode — e.g., omitting node kinds with no extractable signature.
type SignatureNodeTypes = FunctionNodeTypes;

/// Get signature node types for language
///
/// Returns None for languages that don't use tree-sitter (e.g., JSON).
/// ARCHITECTURE: JSON is handled by the Strategy Pattern in Language::transform_source().
fn get_signature_node_types(language: Language) -> Option<SignatureNodeTypes> {
    match language {
        Language::TypeScript | Language::JavaScript => Some(SignatureNodeTypes {
            function: "function_declaration",
            method: "method_definition",
            extra_function_kinds: &[],
        }),
        Language::Python => Some(SignatureNodeTypes {
            function: "function_definition",
            method: "function_definition",
            extra_function_kinds: &[],
        }),
        Language::Rust => Some(SignatureNodeTypes {
            function: "function_item",
            method: "function_item",
            extra_function_kinds: &[],
        }),
        Language::Go => Some(SignatureNodeTypes {
            function: "function_declaration",
            method: "method_declaration",
            extra_function_kinds: &[],
        }),
        Language::Java => Some(SignatureNodeTypes {
            function: "method_declaration",
            method: "method_declaration",
            extra_function_kinds: &[],
        }),
        // Unreachable: Markdown returns early via extract_markdown_headers_with_spans
        Language::Markdown => Some(SignatureNodeTypes {
            function: "atx_heading",
            method: "atx_heading",
            extra_function_kinds: &[],
        }),
        Language::C | Language::Cpp => Some(SignatureNodeTypes {
            function: "function_definition",
            method: "function_definition",
            extra_function_kinds: &[],
        }),
        Language::CSharp => Some(SignatureNodeTypes {
            function: "method_declaration",
            method: "constructor_declaration",
            extra_function_kinds: &[],
        }),
        Language::Ruby => Some(SignatureNodeTypes {
            function: "method",
            method: "singleton_method",
            extra_function_kinds: &[],
        }),
        Language::Sql => Some(SignatureNodeTypes {
            function: "create_table",
            method: "create_index",
            extra_function_kinds: &[],
        }),
        Language::Kotlin => Some(SignatureNodeTypes {
            function: "function_declaration",
            method: "function_declaration",
            // anonymous_initializer (init {}) omitted: has no parameters/signature to extract
            extra_function_kinds: &["secondary_constructor"],
        }),
        Language::Swift => Some(SignatureNodeTypes {
            function: "function_declaration",
            method: "function_declaration",
            // deinit_declaration omitted: has no parameters/signature to extract
            extra_function_kinds: &["init_declaration"],
        }),
        Language::Bash => Some(SignatureNodeTypes {
            function: "function_definition",
            method: "function_definition",
            extra_function_kinds: &[],
        }),
        Language::Json | Language::Yaml | Language::Toml => None,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)] // Unwrapping/expect is acceptable in tests
mod function_value_tests {
    use super::{transform_signatures, transform_signatures_with_spans_and_line_map};
    use crate::transform::utils::tests::parse_test_source;
    use crate::{Language, Parser, TransformConfig};

    /// The signatures view of `source` in a file with extension `ext`, with
    /// its source line map.
    fn view_ext(language: Language, ext: &str, source: &str) -> (String, Vec<usize>) {
        let mut parser = Parser::new_for_extension(language, ext).unwrap();
        let tree = parser.parse(source).unwrap();
        let (text, _spans, line_map) = transform_signatures_with_spans_and_line_map(
            source,
            &tree,
            language,
            &TransformConfig::default(),
        )
        .unwrap();
        (text, line_map)
    }

    fn view(language: Language, source: &str) -> (String, Vec<usize>) {
        view_ext(language, "", source)
    }

    fn ts(source: &str) -> String {
        view(Language::TypeScript, source).0
    }

    /// T1: the reproduction of #679, exact text.
    #[test]
    fn named_arrows_print_with_their_name_and_callbacks_print_nothing() {
        let source = "export const top = (a: number): number => a + 1;
export function outer(xs: number[]): number[] {
  const inner = (x: number): number => {
    return x * 2;
  };
  return xs.map((x) => inner(x));
}
export class C {
  run(): void {
    setTimeout(() => {
      this.stop();
    }, 1);
  }
  stop(): void {}
}
";
        assert_eq!(
            ts(source),
            "export const top = (a: number): number =>\n\
             export function outer(xs: number[]): number[]\n\
             const inner = (x: number): number =>\n\
             run(): void\n\
             stop(): void"
        );
    }

    /// T2: each owner kind gives the name; values with no owner print nothing.
    #[test]
    fn each_owner_kind_names_its_function_value() {
        let cases: [(&str, &str); 13] = [
            (
                "const a = 1, b = function g(q: number) { return q; };",
                "const b = function g(q: number)",
            ),
            (
                "class K {\n  @Input() private readonly h = (e: Event): void => {};\n}",
                "private readonly h = (e: Event): void =>",
            ),
            (
                "const api = { get: (id: string) => id, put(id: string) {} };",
                "get: (id: string) =>\nput(id: string)",
            ),
            (
                "exports.h = async function (ev: string) { return ev; };",
                "exports.h = async function (ev: string)",
            ),
            (
                "let v = (n: number) => n;\nvar w = function (n: number) { return n; };",
                "let v = (n: number) =>\nvar w = function (n: number)",
            ),
            (
                "(() => { function deep(z: number) {} })();",
                "function deep(z: number)",
            ),
            ("function f() { return () => 1; }", "function f()"),
            ("const xs = [() => 1, function () {}];", ""),
            ("const t = c ? () => 1 : () => 2;", ""),
            ("const el = <button onClick={() => go()}>x</button>;", ""),
            ("xs.forEach((x) => use(x));", ""),
            // A comment before the declarator stays out of the keyword.
            (
                "const // the handler\n  onSave = (e: Event) => e;",
                "const onSave = (e: Event) =>",
            ),
            ("export = (a: number) => a;", "export = (a: number) =>"),
        ];
        for (source, want) in cases {
            let ext = if source.contains('<') { "tsx" } else { "ts" };
            assert_eq!(
                view_ext(Language::TypeScript, ext, source).0,
                want,
                "{source}"
            );
        }
    }

    /// Wrapped values: the function is the first argument of each wrapper
    /// call, and the outer call is the value of a module-level declarator or
    /// of `export default`.
    #[test]
    fn module_level_wrapped_values_print_with_their_name() {
        let cases: [(&str, &str); 11] = [
            (
                "export const Card = memo((p: Props) => {\n  return null;\n});",
                "export const Card = memo((p: Props) =>",
            ),
            (
                "const Input = forwardRef<HTMLInputElement, Props>((props, ref) => null);",
                "const Input = forwardRef<HTMLInputElement, Props>((props, ref) =>",
            ),
            (
                "const Both = memo(forwardRef((p: P, r: R) => null));",
                "const Both = memo(forwardRef((p: P, r: R) =>",
            ),
            (
                "export default memo(function Card(p: Props) { return null; });",
                "export default memo(function Card(p: Props)",
            ),
            // Not the first argument: a later argument can hold body text.
            ("const s = select([a, b], (x: number) => x);", ""),
            // Inside a function body the call holds data, not a function.
            (
                "function f(xs: number[]) {\n  const ys = xs.map((x) => x + 1);\n  const cb = useCallback((e: E) => {}, []);\n}",
                "function f(xs: number[])",
            ),
            // A wrapper call that is not the value prints nothing.
            ("memo((p: Props) => null);", ""),
            // Dotted names pass; skim reads syntax, so a top-level map prints.
            (
                "const L = React.lazy(() => import(\"./x\"));\nconst ys = xs.map((x: number) => x + 1);",
                "const L = React.lazy(() =>\nconst ys = xs.map((x: number) =>",
            ),
            // A callee that holds code prints nothing: no body goes into a line.
            (
                "export const ids = rows\n  .filter((r) => {\n    function check(x: number): boolean { return x > 1; }\n    return check(r.n);\n  })\n  .map((r) => r.id);",
                "function check(x: number): boolean",
            ),
            (
                "const C = withStyles((t: T) => ({ root: t.main }))((p: Props) => null);",
                "",
            ),
            ("const D = ((x: number) => x * 2)((p: Props) => null);", ""),
        ];
        for (source, want) in cases {
            assert_eq!(ts(source), want, "{source}");
        }
    }

    /// T3: a signature that starts on the owner row maps to that row, and
    /// its second line maps to the next row.
    #[test]
    fn owner_row_starts_the_line_map() {
        let source = "// head\nconst f =\n  (a: number): number => a;\n";
        let tree = parse_test_source(Language::TypeScript, source);
        let (text, spans, line_map) = transform_signatures_with_spans_and_line_map(
            source,
            &tree,
            Language::TypeScript,
            &TransformConfig::default(),
        )
        .unwrap();
        assert_eq!(text, "const f =\n  (a: number): number =>");
        assert_eq!(line_map, vec![2, 3]);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].source_range, Some(1..3));
    }

    const EXPORTED_FUNCTIONS: &str = "\
export function f(a: number): number { return a; }
export async function g(a: number) { return a; }
export const top = (a: number): number => a;
export let a = () => 1, b = () => 2;
export const Card = memo((p: Props) => null);";
    const EXPORTED_SIGNATURES: &str = "export function f(a: number): number\n\
export async function g(a: number)\n\
export const top = (a: number): number =>\n\
export let a = () =>\n\
export let b = () =>\n\
export const Card = memo((p: Props) =>";
    const DEFAULT_FUNCTION: &str = "export default function dd(x: number): number { return x; }";
    const DEFAULT_SIGNATURE: &str = "export default function dd(x: number): number";

    #[test]
    fn typescript_declarations_keep_export() {
        assert_eq!(ts(EXPORTED_FUNCTIONS), EXPORTED_SIGNATURES);
    }

    #[test]
    fn named_default_function_has_one_prefix() {
        assert_eq!(ts(DEFAULT_FUNCTION), DEFAULT_SIGNATURE);
    }

    #[test]
    fn tsx_declarations_keep_export() {
        let source = format!("{EXPORTED_FUNCTIONS}\n{DEFAULT_FUNCTION}");
        assert_eq!(
            view_ext(Language::TypeScript, "tsx", &source).0,
            format!("{EXPORTED_SIGNATURES}\n{DEFAULT_SIGNATURE}")
        );
    }

    #[test]
    fn javascript_declarations_keep_export() {
        let source = "export function f(a) { return a; }\nexport const top = (a) => a;";
        for ext in ["js", "jsx", "mjs", "cjs"] {
            assert_eq!(
                view_ext(Language::JavaScript, ext, source).0,
                "export function f(a)\nexport const top = (a) =>",
                "{ext}"
            );
        }
    }

    #[test]
    fn nested_declarator_does_not_inherit_export() {
        let source = "export let a = () => { const x = () => 1; }, b = () => 2;";
        assert_eq!(
            ts(source),
            "export let a = () =>\nconst x = () =>\nexport let b = () =>"
        );
    }

    #[test]
    fn methods_and_nested_declarations_do_not_inherit_export() {
        let source = "export class C { m() { function f() {} const x = () => 1; } }";
        assert_eq!(ts(source), "m()\nfunction f()\nconst x = () =>");
    }

    #[test]
    fn owner_default_arrow_unchanged() {
        assert_eq!(
            ts("export default (p: string): string => \"x\";"),
            "export default (p: string): string =>"
        );
    }

    #[test]
    fn owner_default_anonymous_function_unchanged() {
        assert_eq!(
            ts("export default function (a: number): number { return a; }"),
            "export default function (a: number): number"
        );
    }

    #[test]
    fn comment_after_export_stays_out_of_signature() {
        assert_eq!(ts("export /* c */ function f() {}"), "export function f()");
    }

    #[test]
    fn split_export_maps_to_function_row() {
        let source = "export /*\n*/ function split(a: number): number { return a; }";
        let tree = parse_test_source(Language::TypeScript, source);
        let (text, spans, line_map) = transform_signatures_with_spans_and_line_map(
            source,
            &tree,
            Language::TypeScript,
            &TransformConfig::default(),
        )
        .unwrap();
        assert_eq!(text, "export function split(a: number): number");
        assert_eq!(line_map, [2]);
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].source_range, Some(1..2));
    }

    #[test]
    fn split_export_crlf_keeps_one_signature_line() {
        assert_eq!(
            ts("export /*\r\n*/ function split(a: number): number { return a; }"),
            "export function split(a: number): number"
        );
    }

    #[test]
    fn standalone_export_identifier_does_not_prefix_function() {
        let source = "export\nfunction split(a: number): number { return a; }";
        assert_eq!(ts(source), "function split(a: number): number");
    }

    #[test]
    fn namespace_member_keeps_export() {
        assert_eq!(
            ts("namespace N { export function f() {} }"),
            "export function f()"
        );
    }

    #[test]
    fn reexports_add_no_signature() {
        let source = "export { a as b }; export * from \"m\"; export type { T };\n\
                      export as namespace X; export import X = require(\"x\");";
        assert_eq!(ts(source), "");
    }

    #[test]
    fn separate_export_does_not_prefix_function() {
        let cases = [
            (
                Language::TypeScript,
                "function h() {}\nexport { h };",
                "function h()",
            ),
            (
                Language::TypeScript,
                "function h() {}\nexport { h as k };",
                "function h()",
            ),
            (
                Language::TypeScript,
                "function h() {}\nexport default h;",
                "function h()",
            ),
            (
                Language::TypeScript,
                "function h() {}\nexport = h;",
                "function h()",
            ),
            (
                Language::JavaScript,
                "function h() {}\nmodule.exports = { h };",
                "function h()",
            ),
        ];
        for (language, source, want) in cases {
            let tree = parse_test_source(language, source);
            assert!(!tree.root_node().has_error(), "{source}");
            assert_eq!(
                transform_signatures(source, &tree, language, &TransformConfig::default()).unwrap(),
                want,
                "{source}"
            );
        }
    }

    #[test]
    fn function_body_error_drops_export() {
        let source = "export function g(a: number): number { const x = ; }";
        let tree = parse_test_source(Language::TypeScript, source);
        let stmt = tree.root_node().named_child(0).unwrap();
        let decl = stmt.child_by_field_name("declaration").unwrap();
        assert_eq!(
            (stmt.kind(), stmt.has_error(), decl.kind(), decl.has_error()),
            ("export_statement", true, "function_declaration", true)
        );
        assert_eq!(ts(source), "function g(a: number): number");
    }

    /// T4: JavaScript takes the same path.
    #[test]
    fn javascript_function_values_take_the_same_rule() {
        let source = "module.exports.f = function (a) {\n  return a;\n};\narr.forEach(function (x) {\n  use(x);\n});\nclass K {\n  h = (e) => e;\n}\n";
        assert_eq!(
            view(Language::JavaScript, source).0,
            "module.exports.f = function (a)\nh = (e) =>"
        );
    }
}
