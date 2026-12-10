//! Local TP-6 evidence. Read clean pins only. Never run skim, clone or fetch.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{Context, Result, ensure};
use regex::Regex;
use rskim_bench::scoreboard::corpus::{CorpusSpec, DEFAULT_CORPUS_DIR, load_corpora};
use rskim_bench::scoreboard::test_support::FixtureRepo;
use rskim_bench::scoreboard::universe::{GitIsolation, TextUniverse, text_universe_with_omissions};
use rskim_oracle::roles::{RoleSite, SiteRole, definition_names, role_site_list};
use rskim_oracle::structural::{LangClass, OracleLang, classify};
use rskim_research::clone::output_with_timeout_capped;
use tree_sitter::{Node, Parser, Point};

const PARSE_CAP: usize = 1024 * 1024; // Graph per-file parse cap.
const MAX_BLOB: usize = 16 * 1024 * 1024; // Allows evidence for the two excluded blobs.
const MAX_ANCESTOR_DEPTH: usize = 256;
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
        output.cap_hit.is_none(),
        "git {args:?}: output exceeded {MAX_BLOB} bytes"
    );
    ensure!(output.status.success(), "git {args:?}: {}", output.status);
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
fn is_top_level(node: Node<'_>, lang: OracleLang) -> Result<bool> {
    let mut ancestors = std::iter::successors(node.parent(), Node::parent);
    let Some(declaration) = ancestors.next() else {
        return Ok(false);
    };
    if lang == OracleLang::Go && declaration.kind() == "method_declaration" {
        return Ok(false);
    }
    for _ in 1..MAX_ANCESTOR_DEPTH {
        let Some(parent) = ancestors.next() else {
            return Ok(true);
        };
        let kind = parent.kind();
        // In Python, `module` is the file root, not a nested scope.
        if matches!(lang, OracleLang::TypeScript | OracleLang::Tsx)
            && matches!(kind, "internal_module" | "module")
        {
            return Ok(false);
        }
        if matches!(
            kind,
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
                | "object"
                | "func_literal"
                | "method_declaration"
        ) {
            return Ok(false);
        }
    }
    anyhow::bail!("declaration ancestor depth reaches the limit of {MAX_ANCESTOR_DEPTH}")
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
        if is_top_level(node, lang)? {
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

/// Count overlapping literal starts. A whole word has no word character on
/// either side. Check only the adjacent characters, not the rest of the file.
fn lexical_counts(source: &str, name: &str, word_char: &Regex) -> (usize, usize) {
    let mut whole = 0;
    let mut literal = 0;
    let mut from = 0;
    let Some(first) = name.chars().next() else {
        return (0, 0);
    };
    let is_word = |c: char| word_char.is_match(c.encode_utf8(&mut [0; 4]));
    for _ in 0..source.len() {
        let Some(offset) = source[from..].find(name) else {
            break;
        };
        let i = from + offset;
        literal += 1;
        let before = source[..i].chars().next_back();
        let after = source[i + name.len()..].chars().next();
        whole += usize::from(!before.is_some_and(is_word) && !after.is_some_and(is_word));
        from = i + first.len_utf8();
    }
    (whole, literal)
}

fn role_counts(
    file: &CodeFile<'_>,
    set: &SeedSet<'_>,
    sites: &[RoleSite],
    show: bool,
) -> [usize; 4] {
    let mut counts = [0; 4];
    for site in sites.iter().filter(|s| set.names.contains(s.name.as_str())) {
        counts[match site.role {
            SiteRole::Def => 0,
            SiteRole::Call => 1,
            SiteRole::Import => 2,
            SiteRole::Ref => 3,
        }] += 1;
        if show && site.role != SiteRole::Def {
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
    counts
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
    let word_char = Regex::new(r"\w")?;
    let names: Vec<_> = names.into_iter().collect();
    let mut totals = vec![[0; 3]; sets.len()];
    let mut maxima = vec![(0, ""); sets.len()];
    for file in files {
        let sites = file
            .lang
            .map(|lang| role_site_list(lang, file.source, &names))
            .transpose()?
            .unwrap_or_default();
        let lexical: BTreeMap<_, _> = names
            .iter()
            .map(|&name| (name, lexical_counts(file.source, name, &word_char)))
            .collect();
        for (index, set) in sets.iter().enumerate() {
            let eligible = set.target.is_none_or(|(target, family)| {
                file.path != target && file.lang.is_some_and(|lang| oracle_family(lang) == family)
            });
            let show = eligible && [comparator, clash, small].contains(&set.label);
            let counts = role_counts(file, set, &sites, show);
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

/// Check the actual reason for each code path. A count cannot associate a
/// reason with its path. A blob size cannot tell why a worktree read failed.
fn verified_universe(
    root: &Path,
    isolation: &GitIsolation,
    tracked: &BTreeMap<&str, (usize, &str)>,
    expected: &BTreeMap<&str, &str>,
) -> Result<TextUniverse> {
    let mut measured = BTreeMap::new();
    let universe = text_universe_with_omissions(root, isolation, |path, reason| {
        if code(path) {
            measured.insert(path.to_owned(), reason);
        }
    })?;
    for (path, text) in universe.files().filter(|(path, _)| code(path)) {
        ensure!(tracked.contains_key(path), "untracked code path {path:?}");
        if text.len() > PARSE_CAP {
            measured.insert(path.to_owned(), "parse_cap");
        }
    }
    for &path in tracked.keys() {
        ensure!(
            universe.contains(path) || measured.contains_key(path),
            "no read outcome for tracked code path {path:?}"
        );
    }
    ensure!(
        measured.len() == expected.len()
            && expected
                .iter()
                .all(|(&path, reason)| measured.get(path) == Some(reason)),
        "omissions {measured:?}, expected {expected:?}"
    );
    Ok(universe)
}

fn census(root: &Path, isolation: &GitIsolation, spec: &CorpusSpec) -> Result<()> {
    let (comparator, clash, small) = inputs(&spec.name)?;
    println!("CORPUS\t{}\t{}", spec.name, spec.commit);
    let tree = git(root, isolation, &["ls-tree", "-rlz", &spec.commit])?;
    let tracked = tracked_code(&tree)?;
    let expected = if spec.name == "skim" {
        OMITTED.into_iter().collect()
    } else {
        BTreeMap::new()
    };
    let universe = verified_universe(root, isolation, &tracked, &expected)?;
    let shell_heads =
        Regex::new(r"(?m)^[\t ]*(?:function[\t ]+[^\s(]+|[a-zA-Z_][a-zA-Z_0-9]*[\t ]*\([\t ]*\))")?;
    let mut omitted_text = BTreeMap::new();
    for (&path, &reason) in &expected {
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
            omission: expected.get(path).copied(),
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
fn lexical_counts_preserve_overlaps_and_unicode_boundaries() -> Result<()> {
    let word_char = Regex::new(r"\w")?;
    assert_eq!(lexical_counts("$$$", "$$", &word_char), (2, 2));
    assert_eq!(lexical_counts("éget get_ get", "get", &word_char), (1, 3));
    Ok(())
}

#[test]
fn file_seeds_exclude_members_in_all_six_grammars() -> Result<()> {
    let rust = "struct Root; impl Root { fn method() {} }\n\
                fn outer() { fn nested() {} }\n\
                mod inner { fn member() {} }";
    let go = "package sample\ntype Root struct{}\nfunc (r Root) Method() {}\nfunc Top() {}\n";
    let python = "class Root:\n    def method(self): pass\ndef top(): pass\n";
    let js = "class Root { method() {} }\n\
              const bag = { member() {} };\n\
              const arrow = () => 1;";
    let ts = "export namespace scope { export function scoped() {} }\n\
              declare module 'ambient' { export function ambientMember(): void; }\n\
              const bag = { member() {} };\n\
              const arrow = () => 1;";
    let tsx = "export namespace scope { export function scoped() {} }\n\
               declare module 'ambient' { export function ambientMember(): void; }\n\
               const bag = { member() {} };\n\
               const arrow = () => <div />;";
    let cases: [(OracleLang, &str, &[&str]); 6] = [
        (OracleLang::Rust, rust, &["Root", "outer", "inner"]),
        (OracleLang::Go, go, &["Root", "Top"]),
        (OracleLang::Python, python, &["Root", "top"]),
        (OracleLang::JavaScript, js, &["Root", "bag", "arrow"]),
        (OracleLang::TypeScript, ts, &["bag", "arrow"]),
        (OracleLang::Tsx, tsx, &["bag", "arrow"]),
    ];
    for (lang, source, expected) in cases {
        let sites = top_level(lang, source)?;
        let names: Vec<_> = sites.iter().map(|site| site.name.as_str()).collect();
        assert_eq!(names, expected, "{lang:?}");
    }
    Ok(())
}

#[test]
fn file_seeds_fail_when_ancestor_depth_cannot_be_verified() {
    let source = format!("{}function deep() {{}}{}", "{".repeat(300), "}".repeat(300));
    let result = top_level(OracleLang::JavaScript, &source);
    assert!(
        matches!(&result, Err(error) if error.to_string().contains("ancestor depth")),
        "{result:?}"
    );
}

#[test]
fn omission_evidence_requires_the_observed_reason_at_the_pinned_path() -> Result<()> {
    use rskim_bench::scoreboard::universe::MAX_FILE_BYTES;

    let repo = FixtureRepo::new();
    let size = usize::try_from(MAX_FILE_BYTES)? + 1;
    let big = vec![b'x'; size];
    repo.write("expected.rs", &big);
    repo.write("other.txt", &big);
    repo.commit_all("pin");
    repo.write("expected.rs", b"\0");

    let git = GitIsolation::new(repo.home());
    let tracked = [("expected.rs", (size, ""))].into();
    let expected = [("expected.rs", "too_large")].into();
    let error = verified_universe(repo.root(), &git, &tracked, &expected)
        .err()
        .context("the large file count comes from a different path")?;
    assert!(error.to_string().contains("binary"), "{error}");
    let actual = [("expected.rs", "binary")].into();
    let universe = verified_universe(repo.root(), &git, &tracked, &actual)?;
    assert_eq!(universe.left_out_count("too_large"), 1);
    Ok(())
}

#[test]
fn parse_cap_omits_only_the_path_above_the_limit() {
    let repo = FixtureRepo::new();
    let big = vec![b'x'; PARSE_CAP + 1];
    repo.write("at.rs", &big[..PARSE_CAP]);
    repo.write("over.rs", &big);
    repo.commit_all("pin");

    let git = GitIsolation::new(repo.home());
    let tracked = [("at.rs", (PARSE_CAP, "")), ("over.rs", (big.len(), ""))].into();
    let error = verified_universe(repo.root(), &git, &tracked, &BTreeMap::new())
        .err()
        .map(|error| error.to_string());
    assert_eq!(
        error.as_deref(),
        Some(r#"omissions {"over.rs": "parse_cap"}, expected {}"#)
    );
}

#[test]
fn universe_rejects_an_admitted_code_path_outside_the_pin() {
    let repo = FixtureRepo::new();
    repo.commit_all("pin");
    repo.write("extra.rs", b"fn extra() {}\n");
    let git = GitIsolation::new(repo.home());

    let error = verified_universe(repo.root(), &git, &BTreeMap::new(), &BTreeMap::new())
        .err()
        .map(|error| error.to_string());
    assert_eq!(error.as_deref(), Some(r#"untracked code path "extra.rs""#));
}

#[test]
fn universe_rejects_a_pinned_code_path_without_a_read_outcome() {
    let repo = FixtureRepo::new();
    repo.commit_all("pin");
    let git = GitIsolation::new(repo.home());
    let tracked = [("missing.rs", (0, ""))].into();

    let error = verified_universe(repo.root(), &git, &tracked, &BTreeMap::new())
        .err()
        .map(|error| error.to_string());
    assert_eq!(
        error.as_deref(),
        Some(r#"no read outcome for tracked code path "missing.rs""#)
    );
}

#[test]
fn census_reports_both_failures_and_tells_the_operator_to_discard_the_run() -> Result<()> {
    let error = finish_census(
        Err(anyhow::anyhow!("blob size changed").context("census evidence")),
        Err(anyhow::anyhow!("skim changed")),
    )
    .err()
    .context("the run must fail")?;
    let report = format!("{error:#}");
    assert!(report.contains("blob size changed"), "{report}");
    assert!(report.contains("census evidence"), "{report}");
    assert!(report.contains("skim changed"), "{report}");
    assert!(report.contains("discard this run"), "{report}");
    Ok(())
}

#[test]
fn census_reports_its_failure_when_the_post_check_passes() -> Result<()> {
    let error = finish_census(Err(anyhow::anyhow!("blob size changed")), Ok(()))
        .err()
        .context("the census error must fail the run")?;
    assert_eq!(error.to_string(), "blob size changed");
    Ok(())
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
    let post_check = corpora.iter().zip(&roots).try_for_each(|(spec, root)| {
        ensure!(clean(root, &isolation, spec)?, "{} changed", spec.name);
        println!("PIN_AFTER\t{}\t{}\tclean", spec.name, spec.commit);
        Ok(())
    });
    finish_census(result, post_check)
}

fn finish_census(result: Result<()>, post_check: Result<()>) -> Result<()> {
    let post_check = post_check.context("post-check failed; discard this run");
    match (result, post_check) {
        (Err(census), Err(post)) => Err(post.context(format!("census failed: {census:#}"))),
        (result, post_check) => post_check.and(result),
    }
}
