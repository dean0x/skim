use std::{collections::BTreeSet, fs, path::Path};

use anyhow::{Context, Result};
use rskim_bench::{
    rivals::{
        arms::Arm,
        parse::{Answer, Item, SkimHolderExclusions},
        score::{Retrieval, SiteScores, score},
        tasks::{TASK_COUNTS, TaskFile, Truth},
        tokens::Cuts,
    },
    scoreboard::{
        corpus::load_corpora,
        golden::load_golden,
        test_support::FixtureRepo,
        universe::{GitIsolation, text_universe},
    },
};

use super::{Fixture, json};

#[test]
fn reports_repeat_byte_for_byte_apart_from_latency() -> Result<()> {
    let f = Fixture::new()?;
    let calls = f.path("calls");
    let rg = f.script(
        "tools/rg/rg",
        "ripgrep fixture",
        "",
        &format!(
            r#"
for arg; do
    case "$arg" in
        --sort=path) ordered=yes ;;
        --) shift; break ;;
    esac
    shift
done
[ "$ordered" = yes ] || exit 90
printf '%s\n' "$1" >> '{}'
printf '%s\n' '{{"type":"summary","data":{{"stats":{{"matched_lines":0,"matches":0}}}}}}'
exit 1
"#,
            calls.display()
        ),
    )?;
    let pins = f.pin_rg(&rg, "ripgrep fixture")?;
    f.skim(
        "",
        r#"
for query; do :; done
if [ "$query" = lookup_1 ]; then
    printf 'not a search result\n'
    printf 'fixture-private-error\n' >&2
    exit 0
fi
printf 'skim search: no match for "%s" (2 files searched, 0 left out)\n' "$query" >&2
exit 1
"#,
    )?;
    let mut snapshots = Vec::new();
    for _ in 0..2 {
        f.write("calls", "")?;
        f.run_pinned(&pins, &[Arm::Skim, Arm::Rg])?;
        let calls = fs::read_to_string(&calls)?;
        assert_eq!(calls.lines().count(), 25);
        assert_eq!(calls.lines().collect::<BTreeSet<_>>().len(), 25);
        let report = json(&f.path("out/rivals.json"))?;
        assert_eq!(report["arms"]["rg"]["order"], "rg --sort=path order");
        assert_eq!(report["arms"]["rg"]["arm_errors"], 0);
        let rows = report["rows"].as_array().context("missing trial rows")?;
        assert_eq!(rows.len(), 50);
        let errors: Vec<_> = rows.iter().filter_map(|row| row.get("arm_error")).collect();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0], "parse error at byte 0");
        assert_eq!(
            rows.iter()
                .filter(|row| row.get("scores").is_some())
                .count(),
            49
        );
        snapshots.push(stable_reports(&f)?);
    }
    assert_eq!(snapshots[0], snapshots[1]);
    Ok(())
}

#[test]
fn rg_scope_check_excludes_only_ignored_truth_and_refuses_extra_lines() -> Result<()> {
    let f = Fixture::with_ignored_site(true)?;
    let hash = f.script("tools/rg/rg", "ripgrep fixture", "", r#"
for arg; do
    if [ "$arg" = -- ]; then shift; break; fi
    shift
done
case "$1" in
    multi_1) line=11 ;;
    multi_3) line=1 ;;
    *) printf '%s\n' '{"type":"summary","data":{"stats":{"matched_lines":0,"matches":0}}}'; exit 1 ;;
esac
printf '%s\n' '{"type":"begin","data":{"path":{"text":"a.rs"}}}'
printf '{"type":"match","data":{"path":{"text":"a.rs"},"lines":{"text":"fixture"},"line_number":%s}}\n' "$line"
printf '%s\n' '{"type":"end","data":{"path":{"text":"a.rs"}}}'
printf '%s\n' '{"type":"summary","data":{"stats":{"matched_lines":1,"matches":1}}}'
"#)?;
    let pins = f.pin_rg(&hash, "ripgrep fixture")?;
    f.run_pinned(&pins, &[Arm::Rg])?;
    let report = json(&f.path("out/rivals.json"))?;
    let rows = report["rows"].as_array().context("missing trial rows")?;
    let checks: Vec<_> = rows
        .iter()
        .filter_map(|row| row.get("rg_scope_check"))
        .cloned()
        .collect();
    assert_eq!(
        serde_json::Value::Array(checks),
        serde_json::json!([
            {"missing":2,"extra":0}, {"missing":2,"extra":0},
            {"missing":0,"extra":0}, {"missing":1,"extra":0}, {"missing":1,"extra":1}
        ])
    );
    let passing = rows
        .iter()
        .find(|row| row["query"] == "multi_1")
        .context("missing multi_1 row")?;
    assert_eq!(
        passing["scores"]["metrics"]["all sites line recall"]["mean"],
        0.5
    );
    let note = "Scope check excludes 1 truth site.";
    let site = "Excluded truth site: skim / multi_1 / ignored.rs:1";
    let notes = report["arms"]["rg"]["notes"]
        .as_array()
        .context("missing rg notes")?;
    assert!(notes.iter().any(|n| n == note));
    assert!(notes.iter().any(|n| n == site));
    let md = fs::read_to_string(f.path("out/rivals.md"))?;
    assert!(md.contains(note));
    assert!(md.contains("ignored.rs:1"));
    Ok(())
}

fn stable_reports(f: &Fixture) -> Result<(String, String)> {
    let data = fs::read_to_string(f.path("out/rivals.json"))?;
    let md = fs::read_to_string(f.path("out/rivals.md"))?;
    let temp = f.path("");
    let home = std::env::var("HOME")?;
    for report in [&data, &md] {
        assert!(!report.contains("fixture-private-error"));
        assert!(!report.contains(temp.to_string_lossy().as_ref()));
        assert!(!report.contains(&home));
    }
    let (data, _) = data
        .split_once(",\n  \"latency_info\":")
        .context("missing JSON latency")?;
    let (md, _) = md
        .split_once("\n## Latency (INFO)\n")
        .context("missing Markdown latency")?;
    Ok((data.to_owned(), md.to_owned()))
}

#[test]
fn every_frozen_task_distinguishes_gold_from_missing_or_planted_sites() -> Result<()> {
    let scoreboard = Path::new(env!("CARGO_MANIFEST_DIR")).join("scoreboard");
    let repo = FixtureRepo::new();
    let universe = text_universe(repo.root(), &GitIsolation::new(repo.home()))?;
    let expected: usize = TASK_COUNTS
        .iter()
        .map(|row| {
            [row.lookup, row.multi, row.clash, row.noanswer]
                .iter()
                .map(|(seen, held)| seen + held)
                .sum::<usize>()
        })
        .sum();
    let mut checked = 0;
    for spec in load_corpora(&scoreboard.join("corpora.toml"))? {
        let file = format!("{}.toml", spec.name);
        let golden = load_golden(&scoreboard.join("golden").join(&file))?;
        let tasks = TaskFile::load(&scoreboard.join("rivals/tasks").join(file), &spec, &golden)?;
        tasks.check_counts(&spec.name)?;
        // rg has no holder claims. Use an empty exclusion set without real clones.
        let no_holders = tasks
            .tasks()
            .iter()
            .find(|task| task.holders().is_empty())
            .context("expected at least one task without holder truth")?;
        let excluded = SkimHolderExclusions::for_task(no_holders, &universe)?;
        for task in tasks.tasks() {
            let hits = gold(task.truth());
            let misses = Answer {
                items: if hits.empty {
                    vec![item("planted.txt", 1)]
                } else {
                    Vec::new()
                },
                empty: !hits.empty,
            };
            for (answer, correct) in [(&hits, true), (&misses, false)] {
                let cuts = Cuts {
                    at_2000: usize::MAX,
                    at_8000: usize::MAX,
                };
                let result = score(Arm::Rg, task, answer, cuts, &excluded);
                assert_scores(result.retrieval, correct, task.id());
            }
            checked += 1;
        }
    }
    assert!(checked > 0);
    assert_eq!(checked, expected);
    Ok(())
}

fn item(path: &str, line: u32) -> Item {
    Item {
        path: path.to_owned(),
        line,
        stdout_line: 1,
        span: None,
        holder: None,
        assignment: None,
    }
}

fn gold(truth: &Truth<'_>) -> Answer {
    let items = match truth {
        Truth::Lookup { def, sites } => sites.as_ref().map_or_else(
            || vec![item(&def.path, def.line)],
            |sites| sites.iter().map(|(path, line)| item(path, *line)).collect(),
        ),
        Truth::Multi { sites } => sites
            .iter()
            .map(|site| item(&site.path, site.line))
            .collect(),
        Truth::Clash {
            defs, calls, sites, ..
        } => sites.as_ref().map_or_else(
            || {
                defs.iter()
                    .map(|site| item(&site.path, site.line))
                    .chain(calls.iter().map(|site| item(&site.path, site.line)))
                    .collect()
            },
            |sites| sites.iter().map(|(path, line)| item(path, *line)).collect(),
        ),
        Truth::NoAnswer(_) => Vec::new(),
    };
    Answer {
        items,
        empty: matches!(truth, Truth::NoAnswer(_)),
    }
}

fn assert_scores(result: Retrieval, correct: bool, id: &str) {
    let value = f64::from(correct);
    let expect = SiteScores {
        file_recall: value,
        file_precision: value,
        line_recall: value,
        line_precision: value,
    };
    match result {
        Retrieval::Lookup { sites, located, .. } => {
            assert_eq!(sites, expect, "{id}");
            assert_eq!(located.full, correct, "{id}");
        }
        Retrieval::Multi {
            all_sites,
            code_sites,
        } => {
            assert_eq!(all_sites.full, expect, "{id}");
            assert_eq!(code_sites.full.line_recall, value, "{id}");
        }
        Retrieval::Clash { sites, .. } => assert_eq!(sites.full, expect, "{id}"),
        Retrieval::NoAnswer { correctly_empty } => assert_eq!(correctly_empty, correct, "{id}"),
    }
}
