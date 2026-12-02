#![allow(clippy::unwrap_used)]

use super::*;
use crate::scoreboard::{
    corpus::load_corpora,
    golden::load_golden,
    test_support::FixtureRepo,
    universe::{GitIsolation, text_universe},
};

const PIN: &str = "1111111111111111111111111111111111111111";
const MULTI: &str = r#"
[[multi]]
query = "target"
sites = [
  {path = "src.py", line = 1, role = "def"},
  {path = "src.py", line = 5, role = "call"},
  {path = "src.py", line = 9, role = "call"},
]
"#;
const SOURCE: &str = "def target(): pass\nclass Thing:\n    @staticmethod\n    def method():\n        closure = lambda: target()\n        closure()\n        return None\n\ntarget()\n# example_only\n";
const METHOD: &str = r#"
[[holder]]
task = "target"
path = "src.py"
line = 5
value = {name = "method", line = 4, first_line = 3, end_line = 7}
"#;
const MODULE: &str = r#"
[[holder]]
task = "target"
path = "src.py"
line = 9
value = "module"
"#;

fn fixture<T>(data: &str, run: impl FnOnce(&Path, &CorpusSpec, &LoadedGolden) -> T) -> T {
    let dir = tempfile::tempdir().unwrap();
    let tasks = dir.path().join("tasks.toml");
    let golden = dir.path().join("golden.toml");
    let header = format!("corpus = \"demo\"\ncommit = \"{PIN}\"\n");
    std::fs::write(&tasks, format!("{header}{data}")).unwrap();
    std::fs::write(&golden, format!("{header}\n[[lookup]]\nid = 'demo-U01'\nquery = 'seen_name'\norigin = 'seed'\ndef = {{path = 'src.py', line = 1, first_line = 1, end_line = 1}}\n")).unwrap();
    let spec = CorpusSpec {
        name: "demo".into(),
        url: String::new(),
        commit: PIN.into(),
        language: "Rust".into(),
    };
    run(&tasks, &spec, &load_golden(&golden).unwrap())
}

fn reject(data: &str, reason: &str) {
    fixture(data, |path, spec, golden| {
        assert_error(TaskFile::load(path, spec, golden), reason)
    });
}

fn assert_error<T: std::fmt::Debug>(result: Result<T>, reason: &str) {
    assert!(result.is_err(), "expected {reason:?}, got success");
    let err = format!("{:#}", result.unwrap_err());
    assert!(err.contains(reason), "expected {reason:?}, got {err}");
}

fn verify_fixture(data: &str) -> Result<()> {
    let repo = FixtureRepo::new();
    repo.write("src.py", SOURCE);
    repo.commit_all("task fixture");
    let universe = text_universe(repo.root(), &GitIsolation::new(repo.home()))?;
    fixture(data, |path, spec, golden| {
        TaskFile::load(path, spec, golden)?.verify(&universe)
    })
}

#[test]
fn rejects_commit_mismatch() {
    fixture(MULTI, |path, spec, golden| {
        let mut other = spec.clone();
        other.commit = "2".repeat(40);
        assert_error(
            TaskFile::load(path, &other, golden),
            "task commit differs from pin",
        );
    });
}

#[test]
fn rejects_corpus_mismatch() {
    fixture(MULTI, |path, spec, golden| {
        let mut other = spec.clone();
        other.name = "other".into();
        assert_error(
            TaskFile::load(path, &other, golden),
            "task corpus differs from pin",
        );
    });
}

#[test]
fn rejects_golden_commit_mismatch() {
    fixture(MULTI, |path, spec, golden| {
        let mut other = golden.clone();
        other.file.commit = "2".repeat(40);
        assert_error(
            TaskFile::load(path, spec, &other),
            "golden header differs from pin",
        );
    });
}

#[test]
fn refuses_unknown_or_mixed_truth_fields() {
    reject("extra = true", "invalid task TOML");
    reject(
        &format!("{MULTI}\nfrom = \"demo-R01\""),
        "invalid task TOML",
    );
    reject(
        &format!(
            "{MULTI}{}",
            METHOD.replace("end_line = 7", "end_line = 7, bogus = 1")
        ),
        "invalid task TOML",
    );
}

#[test]
fn refuses_large_files() {
    reject(
        &format!("# {}", "a".repeat(512 * 1024)),
        "task file exceeds size cap",
    );
}

#[test]
fn refuses_excess_task_count() {
    reject(&MULTI.repeat(129), "task count exceeds cap");
}

#[test]
fn refuses_query_charset_and_length() {
    for query in [
        "-target".into(),
        "ta\\u0000rget".into(),
        "ta\\nrget".into(),
        "9target".into(),
        "a".repeat(129),
    ] {
        reject(
            &MULTI.replace("\"target\"", &format!("\"{query}\"")),
            "invalid task query",
        );
    }
}

#[test]
fn refuses_large_truth() {
    let sites = "{path = 'a', line = 1, role = 'def'},".repeat(2049);
    reject(
        &format!("[[multi]]\nquery = 'target'\nsites = [{sites}]"),
        "truth size exceeds cap",
    );
}

#[test]
fn refuses_paths_that_do_not_name_plain_relative_keys() {
    for path in [
        "/src.py",
        "a/../src.py",
        "./src.py",
        "a//src.py",
        "C:/src.py",
        "a\\\\src.py",
        &"x".repeat(4097),
    ] {
        reject(&MULTI.replace("src.py", path), "invalid relative path");
    }
}

#[test]
fn refuses_an_unknown_golden_id() {
    reject(
        "[[lookup]]\nfrom = 'no-such-golden-id'",
        "unknown lookup golden id",
    );
}

#[test]
fn refuses_a_new_name_in_golden_data() {
    reject(
        &LOOKUP.replace("target", "seen_name"),
        "new task name occurs in golden data",
    );
}

#[test]
fn refuses_empty_or_invalid_line_truth() {
    reject(
        "[[multi]]\nquery = 'target'\nsites = []",
        "empty multi truth",
    );
    reject(
        &MULTI.replace("line = 5", "line = 0"),
        "site line must be positive",
    );
    reject(
        &LOOKUP.replace("first_line = 1", "first_line = 2"),
        "invalid span line range",
    );
}

const CLASH: &str = r#"
[[clash]]
query = 'target'
sites = [{path = 'src.py', line = 1}, {path = 'src.py', line = 5}, {path = 'src.py', line = 9}]
defs = [{path = 'src.py', line = 1}, {path = 'src.py', line = 5}]
calls = [{path = 'src.py', line = 9, def = 0}]
split = 'exact'
"#;

#[test]
fn refuses_incomplete_or_out_of_range_clash_truth() {
    reject(
        &CLASH.replace(", {path = 'src.py', line = 5}]", "]"),
        "clash needs at least two definitions and one call",
    );
    reject(
        &CLASH.replace("def = 0", "def = 2"),
        "invalid clash assignment for split",
    );
    reject(
        &CLASH.replace("split = 'exact'", "split = 'none'"),
        "invalid clash assignment for split",
    );
    assert_error(verify_fixture(CLASH), "site role differs from oracle");
}

#[test]
fn refuses_duplicate_task_and_site_keys() {
    reject(&MULTI.repeat(2), "duplicate task id");
    reject(&MULTI.replace("line = 5", "line = 1"), "duplicate site");
}

#[test]
fn rejects_paths_outside_the_universe() {
    assert_error(
        verify_fixture(&MULTI.replace("src.py", "absent.rs")),
        "path not in text universe",
    );
}

#[test]
fn rejects_a_missing_whole_word_site() {
    let data = MULTI.replace("  {path = \"src.py\", line = 9, role = \"call\"},\n", "");
    assert_error(verify_fixture(&data), "whole-word site set differs");
}

#[test]
fn rejects_an_extra_whole_word_site() {
    let data = MULTI.replace(
        "\n]\n",
        "\n  {path = 'src.py', line = 3, role = 'ref'},\n]\n",
    );
    assert_error(verify_fixture(&data), "whole-word site set differs");
}

#[test]
fn rejects_a_false_role() {
    assert_error(
        verify_fixture(&MULTI.replace("role = \"def\"", "role = \"call\"")),
        "site role differs from oracle",
    );
}

const LOOKUP: &str = r#"
[[lookup]]
query = "target"
def = {path = "src.py", line = 1, first_line = 1, end_line = 1}
sites = [{path = "src.py", line = 1}, {path = "src.py", line = 5}, {path = "src.py", line = 9}]
"#;

#[test]
fn rejects_an_out_of_file_span() {
    assert_error(
        verify_fixture(&LOOKUP.replace("end_line = 1", "end_line = 99")),
        "has no line 99",
    );
}

#[test]
fn rejects_a_span_name_line_without_the_query() {
    let data = LOOKUP.replace(
        "line = 1, first_line = 1, end_line = 1",
        "line = 2, first_line = 2, end_line = 2",
    );
    assert_error(verify_fixture(&data), "name line does not hold query");
}

#[test]
fn rejects_a_lookup_span_at_a_call() {
    let data = LOOKUP.replace(
        "line = 1, first_line = 1, end_line = 1",
        "line = 5, first_line = 5, end_line = 5",
    );
    assert_error(verify_fixture(&data), "definition differs from oracle");
}

#[test]
fn rejects_a_nonempty_no_answer_oracle() {
    for kind in ["comment-or-doc", "one-letter-variant", "other-corpus"] {
        let data = format!("[[noanswer]]\nquery = 'target'\nkind = '{kind}'");
        assert_error(verify_fixture(&data), "no-answer oracle is not empty");
    }
}

#[test]
fn accepts_an_empty_no_answer_oracle() {
    verify_fixture("[[noanswer]]\nquery = 'missing'\nkind = 'other-corpus'").unwrap();
    verify_fixture("[[noanswer]]\nquery = 'example_only'\nkind = 'comment-or-doc'").unwrap();
}

#[test]
fn rejects_orphan_duplicate_and_partial_holders() {
    reject(
        &format!("{MULTI}{}", MODULE.replace("line = 9", "line = 1")),
        "orphan holder",
    );
    reject(
        &format!("{MULTI}{METHOD}{METHOD}{MODULE}"),
        "duplicate holder",
    );
    reject(&format!("{MULTI}{METHOD}"), "missing holder");
    reject(
        &format!(
            "{MULTI}{}",
            MODULE.replace("task = \"target\"", "task = \"absent\"")
        ),
        "orphan holder task",
    );
}

#[test]
fn refuses_large_holder_truth() {
    reject(
        &format!("{MULTI}{}", MODULE.repeat(2049)),
        "holder count exceeds cap",
    );
}

#[test]
fn accepts_a_typescript_holder_name_with_a_dollar_sign() {
    let data = format!("{MULTI}{METHOD}{MODULE}").replace("src.py", "src.ts");
    for name in ["$ZodCheckIncludes", "check$Includes"] {
        fixture(&data.replace("method", name), |path, spec, golden| {
            TaskFile::load(path, spec, golden).unwrap();
        });
    }
}

#[test]
fn refuses_invalid_holder_names() {
    for name in [
        "",
        "9name",
        "two words",
        "two-words",
        "café",
        &"a".repeat(129),
    ] {
        let holder = METHOD.replace("method", name);
        reject(&format!("{MULTI}{holder}{MODULE}"), "invalid holder name");
    }
}

#[test]
fn refuses_a_task_query_with_a_dollar_sign() {
    reject(
        &MULTI.replace("\"target\"", "\"$target\""),
        "invalid task query",
    );
}

#[test]
fn counts_reject_a_missing_class() {
    let base = scoreboard();
    let spec = load_corpora(&base.join("corpora.toml")).unwrap().remove(0);
    let golden = load_golden(&base.join("golden/skim.toml")).unwrap();
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("tasks.toml");
    std::fs::write(
        &path,
        format!(
            "corpus = 'skim'\ncommit = '{}'\n[[lookup]]\nfrom = 'skim-U01'\n",
            spec.commit
        ),
    )
    .unwrap();
    let tasks = TaskFile::load(&path, &spec, &golden).unwrap();
    assert_error(tasks.check_counts("skim"), "task counts differ");
}

#[test]
fn rejects_a_holder_span_outside_its_call() {
    let data = format!(
        "{MULTI}{}{MODULE}",
        METHOD.replace("end_line = 7", "end_line = 4")
    );
    reject(&data, "holder span does not contain call");
}

#[test]
fn rejects_a_holder_at_an_attribute_line_or_closure_binding() {
    for holder in [
        METHOD.replace("line = 4,", "line = 3,"),
        METHOD.replace(
            "name = \"method\", line = 4",
            "name = \"closure\", line = 5",
        ),
    ] {
        assert_error(
            verify_fixture(&format!("{MULTI}{holder}{MODULE}")),
            "holder name line is not a definition",
        );
    }
}

#[test]
fn accepts_method_holder_for_call_in_closure_and_module_for_top_level() {
    verify_fixture(&format!("{MULTI}{METHOD}{MODULE}")).unwrap();
}

#[test]
fn accepts_a_file_without_holder_truth() {
    verify_fixture(MULTI).unwrap();
}

fn scoreboard() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("scoreboard")
}

// The loader permits a file without holders. The four real freezes cover every call.
fn check_frozen_corpus(corpus: &str, tasks: &TaskFile<'_>) {
    let selection = include_str!("../../../scoreboard/rivals/freeze-transcript.md")
        .split_once("\n## Freeze\n")
        .unwrap()
        .0;
    let section = selection
        .split_once(&format!("\n### {corpus}\n"))
        .unwrap()
        .1
        .split("\n### ")
        .next()
        .unwrap();
    for task in tasks.tasks() {
        let id = task.id();
        let holders: SiteSet = task.holders().keys().cloned().collect();
        assert_eq!(holders, task.calls(), "{corpus}:{id} holder coverage");
        if task.golden_id.is_some() {
            continue;
        }
        let split = match task.split() {
            Split::Seen => "seen",
            Split::HeldOut => "held out",
        };
        let (class, kind) = match task.truth() {
            Truth::Lookup { .. } => ("lookup", ""),
            Truth::Multi { .. } => ("multi-location", ""),
            Truth::Clash { .. } => ("clash", ""),
            Truth::NoAnswer(NearMiss::CommentOrDoc) => ("No-answer", ", Comment or doc"),
            Truth::NoAnswer(NearMiss::OneLetterVariant) => ("No-answer", ", One-letter variant"),
            Truth::NoAnswer(NearMiss::OtherCorpus) => ("No-answer", ", Other corpus"),
        };
        let prefix = format!("- {class}, {split}{kind}: `{id}` ");
        assert!(
            section.lines().any(|line| line.starts_with(&prefix)),
            "{corpus}: no draw entry for {prefix}"
        );
    }
}

#[test]
fn offline_real_task_files_load() {
    let scoreboard = scoreboard();
    let specs = load_corpora(&scoreboard.join("corpora.toml")).unwrap();
    let mut total = 0;
    for spec in &specs {
        let file = format!("{}.toml", spec.name);
        let golden = load_golden(&scoreboard.join("golden").join(&file)).unwrap();
        let tasks =
            TaskFile::load(&scoreboard.join("rivals/tasks").join(&file), spec, &golden).unwrap();
        tasks.check_counts(&spec.name).unwrap();
        check_frozen_corpus(&spec.name, &tasks);
        total += tasks.tasks().len();
    }
    assert_eq!(specs.len(), TASK_COUNTS.len());
    assert!(total > 0);
}

#[test]
fn task_split_uses_lowest_no_answer_key() {
    // Step 0 places `decoding` ahead of `metacharacters` by hash, not file order.
    let data = format!(
        "{LOOKUP}\n[[noanswer]]\nquery = 'metacharacters'\nkind = 'comment-or-doc'\n[[noanswer]]\nquery = 'decoding'\nkind = 'comment-or-doc'"
    );
    fixture(&data, |path, spec, golden| {
        let mut spec = spec.clone();
        let mut golden = golden.clone();
        spec.name = "skim".into();
        golden.file.corpus = spec.name.clone();
        let text = std::fs::read_to_string(path)
            .unwrap()
            .replace("\"demo\"", "\"skim\"");
        std::fs::write(path, text).unwrap();
        let tasks = TaskFile::load(path, &spec, &golden).unwrap();
        let actual: Vec<_> = tasks.tasks().iter().map(|t| (t.id(), t.split())).collect();
        assert_eq!(
            actual,
            [
                ("target", Split::HeldOut),
                ("metacharacters", Split::Seen),
                ("decoding", Split::HeldOut)
            ]
        );
    });
}

#[test]
fn drawn_keys_match_step_zero() {
    let transcript = include_str!("../../../scoreboard/rivals/freeze-transcript.md");
    let mut corpus = "";
    let mut drawn = 0;
    let mut noanswer: Vec<(&str, bool)> = Vec::new();
    for line in transcript.lines().chain(["### end"]) {
        if let Some(section) = line.strip_prefix("### ") {
            if !noanswer.is_empty() {
                assert_eq!(noanswer.len(), 5);
                let lowest = noanswer.iter().min_by_key(|(key, _)| key).unwrap();
                assert!(lowest.1);
                assert_eq!(noanswer.iter().filter(|(_, held)| *held).count(), 1);
                noanswer.clear();
            }
            corpus = section;
        } else if line.starts_with("- ")
            && (line.contains(", held out") || line.starts_with("- No-answer, seen"))
        {
            let mut fields = line.split('`');
            let _ = fields.next();
            let name = fields.next().unwrap();
            let _ = fields.next();
            let key = fields.next().unwrap();
            assert_eq!(order_key(corpus, name), key, "{corpus}:{name}");
            if line.starts_with("- No-answer,") {
                noanswer.push((key, line.contains(", held out")));
            }
            drawn += 1;
        }
    }
    assert_eq!(drawn, 44);
}
