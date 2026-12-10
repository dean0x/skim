//! Local TP-6 evidence. Read clean pins only. Never run skim, clone or fetch.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, ensure};
use regex::Regex;
use rskim_bench::scoreboard::corpus::{CorpusSpec, DEFAULT_CORPUS_DIR, load_corpora};
use rskim_bench::scoreboard::universe::{GitIsolation, MAX_FILE_BYTES, text_universe};
use rskim_oracle::roles::{RoleSite, SiteRole, definition_names, role_site_list};
use rskim_oracle::structural::{LangClass, OracleLang, classify};
use rskim_research::clone::output_with_timeout_capped;
use tree_sitter::{Node, Parser, Point};

const PARSE_CAP: usize = 1024 * 1024; // Graph per-file parse cap.
const MAX_BLOB: usize = 16 * 1024 * 1024; // Allows evidence for the two excluded blobs.
const OMITTED: [(&str, &str); 2] = [
    ("crates/rskim-search/src/ast_weights.rs", "too_large"),
    ("crates/rskim-search/src/weights.rs", "parse_cap"),
];
const COMMON: [&str; 4] = ["new", "parse", "fmt", "get"];
const ZOD_SCHEMAS: &str = "packages/zod/src/v4/core/schemas.ts";

fn inputs(corpus: &str) -> Result<(&'static str, &'static str, &'static str)> {
    Ok(match corpus {
        "skim" => (
            "compute_stability",
            "run_parsed_command",
            "crates/rskim/src/tokens.rs",
        ),
        "ripgrep" => (
            "replace_with_captures_in_context",
            "trim_ascii_prefix",
            "crates/globset/src/pathutil.rs",
        ),
        "flask" => (
            "has_level_handler",
            "send_static_file",
            "src/flask/logging.py",
        ),
        "zod" => (
            "getEnumValues",
            "mergeValues",
            "packages/zod/src/v4/core/config.ts",
        ),
        _ => anyhow::bail!("unexpected corpus {corpus:?}"),
    })
}

fn git(root: &Path, isolation: &GitIsolation, args: &[&str]) -> Result<String> {
    let mut cmd = Command::new("git");
    isolation.apply(&mut cmd);
    cmd.current_dir(root)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let output = output_with_timeout_capped(cmd, "census git", 120, MAX_BLOB)?;
    ensure!(
        output.cap_hit.is_none() && output.status.success(),
        "git {:?}: {}",
        args,
        output.status
    );
    Ok(String::from_utf8(output.stdout)?)
}

fn clean(root: &Path, isolation: &GitIsolation, spec: &CorpusSpec) -> Result<bool> {
    Ok(
        git(root, isolation, &["rev-parse", "HEAD"])?.trim() == spec.commit
            && git(
                root,
                isolation,
                &["status", "--porcelain", "--untracked-files=all"],
            )?
            .is_empty(),
    )
}

/// Keep the extra call grammars in scope, without treating SQL or prose as code.
fn code(path: &str) -> bool {
    match classify(path) {
        LangClass::Oracle(_) => true,
        LangClass::Unscored { language } => matches!(
            language,
            "java" | "c" | "cpp" | "csharp" | "ruby" | "kotlin" | "swift"
        ),
        LangClass::NotIndexed { language, .. } => language == Some("bash"),
    }
}

fn tracked_code(tree: &str) -> Result<BTreeMap<&str, (usize, &str)>> {
    tree.split_terminator('\0')
        .try_fold(BTreeMap::new(), |mut files, entry| {
            let (fields, path) = entry.split_once('\t').context("tree path")?;
            if code(path) {
                let fields: Vec<_> = fields.split_ascii_whitespace().collect();
                let ["100644" | "100755", "blob", id, bytes] = fields.as_slice() else {
                    anyhow::bail!("unexpected code entry {entry:?}");
                };
                ensure!(
                    files.insert(path, (bytes.parse()?, *id)).is_none(),
                    "duplicate {path:?}"
                );
            }
            Ok(files)
        })
}

/// The site API owns the names and locations. Check byte containment in the
/// oracle grammar because the public site exposes only the innermost holder's
/// line range. A Rust impl and a Go receiver exclude methods as PATH seeds.
fn is_top_level(node: Node<'_>, lang: OracleLang) -> bool {
    let mut ancestors = std::iter::successors(node.parent(), |n| n.parent());
    let Some(declaration) = ancestors.next() else {
        return false;
    };
    if lang == OracleLang::Go && declaration.kind() == "method_declaration" {
        return false;
    }
    ancestors.take(MAX_BLOB).all(|parent| {
        !matches!(
            parent.kind(),
            "impl_item"
                | "trait_item"
                | "mod_item"
                | "struct_item"
                | "enum_item"
                | "union_item"
                | "macro_definition"
                | "function_item"
                | "function_signature_item"
                | "enum_variant"
                | "class_definition"
                | "function_definition"
                | "class_declaration"
                | "abstract_class_declaration"
                | "interface_declaration"
                | "enum_declaration"
                | "class"
                | "function_declaration"
                | "function_expression"
                | "generator_function"
                | "generator_function_declaration"
                | "arrow_function"
                | "method_definition"
                | "function_literal"
                | "func_literal"
                | "method_declaration"
        )
    })
}

fn top_level(lang: OracleLang, source: &str) -> Result<Vec<RoleSite>> {
    let names = definition_names(lang, source)?;
    let names: Vec<_> = names.iter().map(|(name, _)| name.as_str()).collect();
    let mut parser = Parser::new();
    parser.set_language(&lang.grammar())?;
    let tree = parser
        .parse(source, None)
        .context("parse declaration ranges")?;
    let mut top = Vec::new();
    for site in role_site_list(lang, source, &names)?
        .into_iter()
        .filter(|site| site.role == SiteRole::Def)
    {
        let row = (site.line - 1) as usize;
        let start = Point::new(row, site.column);
        let end = Point::new(row, site.column + site.name.len());
        let node = tree
            .root_node()
            .descendant_for_point_range(start, end)
            .context("declaration site range")?;
        if is_top_level(node, lang) {
            top.push(site);
        }
    }
    Ok(top)
}

/// The hand-reviewed pinned shell files use ordinary function heads only.
/// For the other small fixtures count delimiter and line slots as a generous
/// upper bound, not as declarations. Demand uses literal hits (even comments
/// and partial words) when there is no oracle.
fn declaration_upper(path: &str, source: &str, shell_heads: &Regex) -> usize {
    if path.ends_with(".sh") || path.ends_with(".bash") {
        shell_heads.find_iter(source).count()
    } else {
        source.lines().count()
            + source
                .bytes()
                .filter(|b| matches!(b, b';' | b'{' | b','))
                .count()
    }
}

struct CodeFile<'a> {
    path: &'a str,
    source: &'a str,
    lang: Option<OracleLang>,
    declarations: Vec<RoleSite>,
    declaration_upper: usize,
    omission: Option<&'static str>,
}

impl CodeFile<'_> {
    fn names(&self) -> BTreeSet<&str> {
        self.declarations
            .iter()
            .map(|site| site.name.as_str())
            .collect()
    }
}

fn oracle_family(lang: OracleLang) -> OracleLang {
    match lang {
        OracleLang::TypeScript | OracleLang::Tsx => OracleLang::JavaScript,
        other => other,
    }
}

struct SeedSet<'a> {
    label: &'a str,
    target: Option<(&'a str, OracleLang)>,
    names: BTreeSet<&'a str>,
}

fn count_sets(
    files: &[CodeFile<'_>],
    sets: &[SeedSet<'_>],
    comparator: &str,
    clash: &str,
    small: &str,
) -> Result<()> {
    let names: BTreeSet<_> = sets
        .iter()
        .flat_map(|set| set.names.iter().copied())
        .collect();
    let words: BTreeMap<_, _> = names
        .iter()
        .map(|&name| {
            Ok((
                name,
                Regex::new(&format!(
                    r"\b{{start-half}}{}\b{{end-half}}",
                    regex::escape(name)
                ))?,
            ))
        })
        .collect::<Result<_>>()?;
    let names: Vec<_> = names.into_iter().collect();
    let mut totals = vec![[0; 3]; sets.len()];
    let mut maxima = vec![(0, ""); sets.len()];
    for file in files {
        let sites = file
            .lang
            .map(|lang| role_site_list(lang, file.source, &names))
            .transpose()?
            .unwrap_or_default();
        let lexical: BTreeMap<_, _> = words
            .iter()
            .map(|(&name, word)| {
                // Check each literal start, including overlapping hits. The
                // matcher reads both boundaries in the original source.
                let mut whole = 0;
                let mut literal = 0;
                let mut from = 0;
                let stride = name.chars().next().map_or(1, char::len_utf8);
                for _ in 0..file.source.len() {
                    let Some(offset) = file.source[from..].find(name) else {
                        break;
                    };
                    let i = from + offset;
                    literal += 1;
                    whole +=
                        usize::from(word.find_at(file.source, i).is_some_and(|m| m.start() == i));
                    from = i + stride;
                }
                (name, (whole, literal))
            })
            .collect();
        for (index, set) in sets.iter().enumerate() {
            let mut counts = [0; 4];
            let eligible = set.target.is_none_or(|(target, family)| {
                file.path != target && file.lang.is_some_and(|lang| oracle_family(lang) == family)
            });
            for site in sites
                .iter()
                .filter(|site| set.names.contains(site.name.as_str()))
            {
                counts[match site.role {
                    SiteRole::Def => 0,
                    SiteRole::Call => 1,
                    SiteRole::Import => 2,
                    SiteRole::Ref => 3,
                }] += 1;
                if eligible
                    && site.role != SiteRole::Def
                    && [comparator, clash, small].contains(&set.label)
                {
                    println!(
                        "SITE\t{}\t{}\t{}\t{:?}\t{}\t{}\t{:?}\t{}",
                        set.label,
                        file.path,
                        site.name,
                        site.role,
                        site.line,
                        site.column,
                        site.holder,
                        site.macro_argument
                    );
                }
            }
            let (whole, literal) = set
                .names
                .iter()
                .map(|name| lexical[name])
                .fold((0, 0), |(w, l), (a, b)| (w + a, l + b));
            // PATH extracts use rows only in non-target files of its family.
            let raw = if eligible { counts[2] + counts[3] } else { 0 };
            let fallback = if eligible && file.lang.is_none() {
                literal
            } else {
                0
            };
            totals[index][if file.omission.is_some() { 1 } else { 0 }] += raw;
            totals[index][2] += fallback;
            if raw + fallback > maxima[index].0 {
                maxima[index] = (raw + fallback, file.path);
            }
            println!(
                "DEMAND\t{}\t{}\t{:?}\t{whole}\t{literal}\t{raw}\t{fallback}",
                set.label,
                file.path,
                file.lang.map(|_| counts)
            );
        }
    }
    for (index, set) in sets.iter().enumerate() {
        let [admitted, omitted, fallback] = totals[index];
        let (max, path) = maxima[index];
        println!(
            "TOTAL\t{}\t{admitted}\t{omitted}\t{fallback}\t{}\t{max}\t{path}",
            set.label,
            admitted + omitted + fallback
        );
    }
    Ok(())
}

fn census(root: &Path, isolation: &GitIsolation, spec: &CorpusSpec) -> Result<()> {
    let (comparator, clash, small) = inputs(&spec.name)?;
    println!("CORPUS\t{}\t{}", spec.name, spec.commit);
    let tree = git(root, isolation, &["ls-tree", "-rlz", &spec.commit])?;
    let tracked = tracked_code(&tree)?;
    let universe = text_universe(root, isolation)?;
    let missing = tracked
        .iter()
        .filter(|(path, _)| !universe.contains(path))
        .map(|(&path, &(bytes, _))| {
            (
                path,
                if bytes as u64 > MAX_FILE_BYTES {
                    "too_large"
                } else {
                    "unexpected"
                },
            )
        });
    let cut = universe
        .files()
        .filter(|(path, text)| code(path) && text.len() > PARSE_CAP)
        .map(|(path, _)| (path, "parse_cap"));
    let measured: BTreeMap<_, _> = missing.chain(cut).collect();
    let expected: BTreeMap<_, _> = if spec.name == "skim" {
        OMITTED.into_iter().collect()
    } else {
        BTreeMap::new()
    };
    ensure!(
        measured == expected,
        "{}: omissions {measured:?}, expected {expected:?}",
        spec.name
    );
    ensure!(
        universe.left_out_count("too_large") == u64::from(spec.name == "skim"),
        "unexpected too_large count"
    );
    let shell_heads =
        Regex::new(r"(?m)^[\t ]*(?:function[\t ]+[^\s(]+|[a-zA-Z_][a-zA-Z_0-9]*[\t ]*\([\t ]*\))")?;
    let mut omitted_text = BTreeMap::new();
    for (&path, &reason) in &measured {
        let (size, id) = tracked[path];
        if reason == "too_large" {
            let text = git(root, isolation, &["cat-file", "blob", id])?;
            ensure!(text.len() == size, "blob size changed for {path:?}");
            omitted_text.insert(path, text);
        }
        println!("OMISSION\t{path}\t{reason}\t{size}");
    }
    let mut files = Vec::with_capacity(tracked.len());
    for (&path, &(size, _)) in &tracked {
        let source = universe
            .text(path)
            .or_else(|| omitted_text.get(path).map(String::as_str))
            .context("code text")?;
        ensure!(source.len() == size, "input size changed for {path:?}");
        let lang = match classify(path) {
            LangClass::Oracle(lang) => Some(lang),
            _ => None,
        };
        let declarations = lang
            .map(|lang| top_level(lang, source))
            .transpose()
            .with_context(|| format!("declarations in {path:?}"))?
            .unwrap_or_default();
        let declaration_upper = if lang.is_none() {
            declaration_upper(path, source, &shell_heads)
        } else {
            declarations.len()
        };
        let file = CodeFile {
            path,
            source,
            lang,
            declarations,
            declaration_upper,
            omission: measured.get(path).copied(),
        };
        println!(
            "FILE\t{path}\t{size}\t{:?}\t{}\t{}\t{:?}",
            lang,
            declaration_upper,
            file.names().len(),
            file.names()
        );
        files.push(file);
    }
    let largest = files
        .iter()
        .filter(|file| file.lang.is_some())
        .max_by_key(|file| (file.declarations.len(), std::cmp::Reverse(file.path)))
        .context("no oracle PATH")?;
    ensure!(
        files
            .iter()
            .filter(|file| file.lang.is_none())
            .all(|file| file.declaration_upper < largest.declarations.len()),
        "non-oracle file can change largest PATH"
    );
    println!(
        "LARGEST\t{}\t{}\t{}",
        largest.path,
        largest.declarations.len(),
        largest.names().len()
    );
    let mut sets: Vec<_> = [comparator, clash]
        .into_iter()
        .chain(COMMON)
        .map(|name| SeedSet {
            label: name,
            target: None,
            names: [name].into(),
        })
        .collect();
    let paths: BTreeSet<_> = [largest.path, small]
        .into_iter()
        .chain((spec.name == "zod").then_some(ZOD_SCHEMAS))
        .collect();
    for path in paths {
        let file = files
            .iter()
            .find(|file| file.path == path)
            .context("missing PATH")?;
        let lang = file.lang.context("PATH outside oracle")?;
        ensure!(
            file.omission.is_none()
                && (path != small || (1..=10).contains(&file.declarations.len())),
            "invalid PATH {path:?}"
        );
        let names = file.names();
        println!(
            "TARGET\t{path}\t{}\t{}\t{names:?}",
            file.declarations.len(),
            names.len()
        );
        sets.push(SeedSet {
            label: path,
            target: Some((path, oracle_family(lang))),
            names,
        });
    }
    count_sets(&files, &sets, comparator, clash, small)
}

#[test]
#[ignore = "local census; requires four clean scoreboard pins"]
fn impact_census() -> Result<()> {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = manifest.join("../..");
    let isolation_home = tempfile::tempdir()?;
    let isolation = GitIsolation::new(isolation_home.path());
    let corpora = load_corpora(&manifest.join("scoreboard/corpora.toml"))?;
    ensure!(corpora.len() == 4, "the census requires four pins");
    let roots: Vec<_> = corpora
        .iter()
        .map(|spec| workspace.join(DEFAULT_CORPUS_DIR).join(&spec.name))
        .collect();
    // The operator may restore a changed pin and retry the full run once.
    // Always check all pins again, including when census extraction fails.
    for (spec, root) in corpora.iter().zip(&roots) {
        ensure!(
            clean(root, &isolation, spec)?,
            "pre-check: {} changed",
            spec.name
        );
        println!("PIN_BEFORE\t{}\t{}\tclean", spec.name, spec.commit);
    }
    let result = corpora
        .iter()
        .zip(&roots)
        .try_for_each(|(spec, root)| census(root, &isolation, spec));
    for (spec, root) in corpora.iter().zip(&roots) {
        ensure!(
            clean(root, &isolation, spec)?,
            "post-check: {} changed; discard this run",
            spec.name
        );
        println!("PIN_AFTER\t{}\t{}\tclean", spec.name, spec.commit);
    }
    result
}
