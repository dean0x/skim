use super::*;
use crate::rivals::{
    score::{CutRecall, SiteScores},
    tools::{Platform, ToolArm, ToolPins},
};

fn case(query: &str) -> Case {
    Case {
        split: "seen",
        class: Class::Multi,
        corpus: "skim".into(),
        query: query.into(),
    }
}

fn metadata(cases: &[Case]) -> Provenance {
    let pins = ToolPins::load().unwrap();
    let mut metadata = Provenance::default();
    metadata
        .record_rival(pins.pin(ToolArm::Probe, Platform::LinuxX86_64))
        .unwrap();
    metadata
        .arms
        .insert(Arm::Skim, Version::skim("skim 3.4.0", "skim-sha"));
    metadata.corpora = BTreeMap::from([
        ("zod".into(), "zod-sha".into()),
        ("skim".into(), "skim-sha".into()),
    ]);
    metadata.cases.extend(cases.iter().cloned());
    metadata
}

fn score(line_recall: f64, holder: HolderScore) -> Score {
    let sites = |line_recall| Sites {
        full: SiteScores {
            line_recall,
            ..SiteScores::default()
        },
        recall: CutRecall {
            at_2000: 0.111111,
            at_8000: 0.222222,
        },
    };
    Score {
        retrieval: Retrieval::Multi {
            all_sites: sites(line_recall),
            code_sites: sites(0.666666),
        },
        holder,
    }
}

fn trial(case: &Case, arm: Arm, result: Result<Score, ArmError>, millis: u64) -> Trial {
    Trial::new(
        case.clone(),
        arm,
        result.map(|score| (score, 42)),
        Duration::from_millis(millis),
    )
}

fn report(millis: u64, reverse: bool) -> Report {
    let (a, b) = (case("alpha"), case("beta"));
    let mut trials = vec![
        trial(
            &a,
            Arm::Skim,
            Ok(score(
                0.333333,
                HolderScore::Measured {
                    right: 1,
                    n: 2,
                    ambiguous_top_label: 1,
                },
            )),
            millis,
        ),
        trial(&b, Arm::Skim, Err(ArmError::Parse { byte: 9 }), millis),
        trial(
            &a,
            Arm::Probe,
            Ok(score(1., HolderScore::Unavailable)),
            millis,
        ),
        trial(
            &b,
            Arm::Probe,
            Ok(score(0., HolderScore::Unavailable)),
            millis,
        ),
    ];
    if reverse {
        trials.reverse();
    }
    Report::new(metadata(&[a, b]), trials).unwrap()
}

#[test]
fn markdown_escapes_table_delimiters_links_html_and_line_breaks() {
    assert_eq!(
        escape("a|`<b>[x](y)\n\r"),
        "a&#124;&#96;&#60;b&#62;&#91;x&#93;&#40;y&#41;&#10;&#13;"
    );
}

#[test]
fn report_shows_both_truths_without_a_headline_and_rounds_values() {
    let report = report(1, false);
    let json = report.to_json().unwrap();
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(value["schema"], 1);
    let cell = &value["seen"]["multi-location"]["skim"];
    assert_eq!(
        cell["metrics"]["all sites line recall"],
        serde_json::json!({"mean": 0.3333, "n": 1, "note": "low n"})
    );
    assert_eq!(cell["metrics"]["code sites line recall"]["mean"], 0.6667);
    assert_eq!(cell["metrics"].get("headline"), None);
    let markdown = report.to_markdown();
    assert!(
        markdown
            .lines()
            .any(|line| line.contains("all sites line recall")
                && line.contains("code sites line recall"))
    );
    assert!(markdown.contains("0.3333 (n 1; low n)"));
}

#[test]
fn report_counts_errors_and_ambiguity_without_including_them_in_means() {
    let report = report(1, false);
    let json: serde_json::Value = serde_json::from_str(&report.to_json().unwrap()).unwrap();
    assert_eq!(json["arms"]["skim"]["arm_errors"], 1);
    let skim = &json["seen"]["multi-location"]["skim"];
    assert_eq!(skim["ambiguous_top_label"], 1);
    assert_eq!(
        skim["metrics"]["holder right"],
        serde_json::json!({"mean": 0.5, "n": 2, "note": "low n"})
    );
    assert_eq!(skim["stderr_tokens_info"]["mean"], 42.);
    let md = report.to_markdown();
    assert!(md.contains("parse error at byte 9"));
    assert!(md.contains("ambiguous top label"));
}

#[test]
fn report_names_the_tracked_link_as_a_corpus_limit() {
    let mut provenance = Provenance::default();
    provenance
        .corpora
        .insert("ripgrep".into(), "fixture-pin".into());
    let report = Report::new(provenance, vec![]).unwrap();
    let json: serde_json::Value = serde_json::from_str(&report.to_json().unwrap()).unwrap();
    let note = "The ripgrep corpus has a tracked link at HomebrewFormula. Paths through this link are outside the text universe.";
    assert_eq!(json["known_limits"]["ripgrep"], note);
    assert!(
        report
            .to_markdown()
            .contains(&format!("## Known limits\n\n- {note}"))
    );
}

#[test]
fn states_and_arm_notes_appear_in_both_formats() {
    let task = case("task");
    let report = Report::new(
        metadata(std::slice::from_ref(&task)),
        vec![
            trial(&task, Arm::Skim, Ok(score(1., HolderScore::NoTruth)), 0),
            trial(
                &task,
                Arm::Probe,
                Ok(score(1., HolderScore::Unavailable)),
                0,
            ),
        ],
    )
    .unwrap();
    let json: serde_json::Value = serde_json::from_str(&report.to_json().unwrap()).unwrap();
    assert_eq!(
        json["held_out"]["multi-location"]["skim"]["note"],
        "none frozen"
    );
    assert_eq!(json["held_out"]["multi-location"]["skim"]["n"], 0);
    assert_eq!(json["seen"]["multi-location"]["rg"]["note"], "not run");
    assert_eq!(
        json["seen"]["multi-location"]["skim"]["metrics"]["holder right"]["note"],
        "no holder truth"
    );
    assert_eq!(
        json["seen"]["multi-location"]["probe"]["metrics"]["holder right"]["note"],
        "NA"
    );
    let holder_limit = json["known_limits"]["skim holder"]
        .as_str()
        .unwrap_or_default();
    assert!(holder_limit.contains("ambiguous top label"));
    assert!(
        report
            .to_markdown()
            .contains(&format!("## Known limits\n\n- {}", escape(holder_limit)))
    );
    assert_eq!(json["counter"]["encoding"], ENCODING);
    assert_eq!(json["counter"]["tiktoken_rs_version"], CRATE_VERSION);
    assert_eq!(json["arms"]["probe"]["version_line"], "probe-code 0.6.0");
    let md = report.to_markdown();
    for note in [
        "none frozen (n 0)",
        "not run (n 0)",
        "no holder truth (n 0)",
        "Strip only the canonical clone root",
        "Sort probe grep",
        "ambiguous top label",
    ] {
        assert!(md.contains(note), "missing note: {note}");
    }
    assert!(md.contains(&escape("PROBE_SKIP_PROJECT_CONFIG")));
    assert!(md.contains("Probe follows links."));
    assert!(
        json["arms"]["probe"]["notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|note| note
                .as_str()
                .is_some_and(|s| s.starts_with("Probe follows links.")))
    );
    assert!(!json["templates"].as_object().unwrap().is_empty());
}

#[test]
fn row_order_is_stable_and_latency_is_separate() {
    let a = report(1, false);
    let b = report(9, true);
    let json = |report: &Report| {
        serde_json::from_str::<serde_json::Value>(&report.to_json().unwrap()).unwrap()
    };
    let (mut a_json, mut b_json) = (json(&a), json(&b));
    assert_ne!(
        a_json.as_object_mut().unwrap().remove("latency_info"),
        b_json.as_object_mut().unwrap().remove("latency_info")
    );
    assert_eq!(a_json, b_json);
    let a_md = a.to_markdown();
    let b_md = b.to_markdown();
    assert_eq!(
        a_md.split_once("## Latency (INFO)").unwrap().0,
        b_md.split_once("## Latency (INFO)").unwrap().0
    );
    let text = a.to_json().unwrap();
    assert!(text.find("\"ast-grep\"").unwrap() < text.find("\"skim\"").unwrap());
}

#[test]
fn class_order_matches_the_lexical_report_label_order() {
    let mut by_class = Class::ALL;
    by_class.sort_unstable();
    let mut by_label = Class::ALL;
    by_label.sort_unstable_by_key(|&class| class_name(class));
    assert_eq!(by_class, by_label);
}

#[test]
fn missing_duplicate_or_unselected_trials_fail_closed() {
    let task = case("task");
    let provenance = || metadata(std::slice::from_ref(&task));
    let skim = || trial(&task, Arm::Skim, Err(ArmError::Timeout), 1);
    let probe = || trial(&task, Arm::Probe, Err(ArmError::Timeout), 1);
    assert_eq!(
        Report::new(provenance(), vec![skim()])
            .err()
            .map(|e| e.to_string()),
        Some("missing rival trial".into())
    );
    assert_eq!(
        Report::new(provenance(), vec![skim(), probe(), skim()])
            .err()
            .map(|e| e.to_string()),
        Some("duplicate rival trial".into())
    );
    let rg = trial(&task, Arm::Rg, Err(ArmError::Timeout), 1);
    assert_eq!(
        Report::new(provenance(), vec![skim(), probe(), rg])
            .err()
            .map(|e| e.to_string()),
        Some("trial for unregistered arm or task".into())
    );
}

fn fff_metadata(cases: &[Case]) -> Provenance {
    let mut provenance = Provenance::default();
    provenance
        .record_rival(
            ToolPins::load()
                .unwrap()
                .pin(ToolArm::Fff, Platform::LinuxX86_64),
        )
        .unwrap();
    provenance.cases.extend(cases.iter().cloned());
    provenance
}

#[test]
fn report_marks_unsupported_pairs_without_trials_or_templates() {
    let multi = case("match_me");
    let provenance = fff_metadata(&[
        multi.clone(),
        Case {
            class: Class::Clash,
            ..case("clash")
        },
        Case {
            class: Class::NoAnswer,
            ..case("absent")
        },
    ]);
    let report = Report::new(
        provenance,
        vec![trial(
            &multi,
            Arm::Fff,
            Ok(score(1., HolderScore::Unavailable)),
            1,
        )],
    )
    .unwrap();
    let json: serde_json::Value = serde_json::from_str(&report.to_json().unwrap()).unwrap();
    assert_eq!(json["schema"], 1);
    assert_eq!(json["seen"]["multi-location"]["fff"]["n"], 1);
    for split in ["seen", "held_out"] {
        for class in ["clash", "no-answer"] {
            assert_eq!(json[split][class]["fff"]["note"], "not supported");
            assert_eq!(json[split][class]["fff"]["n"], 0);
        }
    }
    let templates: Vec<_> = json["templates"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .filter(|key| key.starts_with("fff / "))
        .collect();
    assert_eq!(
        templates,
        [
            "fff / lookup / Python",
            "fff / lookup / Rust",
            "fff / lookup / TypeScript",
            "fff / multi-location / Python",
            "fff / multi-location / Rust",
            "fff / multi-location / TypeScript",
        ]
    );
    let md = report.to_markdown();
    assert_eq!(
        md.lines()
            .filter(|line| *line == "| fff | not supported (n 0) | 0 | (n 0) |")
            .count(),
        4
    );
    assert!(md.contains("- fff: fff is INFO only. Clash and no-answer are not supported."));
}

#[test]
fn report_rejects_a_trial_for_each_unsupported_class() {
    for class in [Class::Clash, Class::NoAnswer] {
        let task = Case {
            class,
            ..case("stray")
        };
        let provenance = fff_metadata(std::slice::from_ref(&task));
        let result = Report::new(
            provenance,
            vec![trial(&task, Arm::Fff, Err(ArmError::Timeout), 1)],
        );
        assert_eq!(
            result.err().map(|err| err.to_string()).as_deref(),
            Some("trial for unsupported arm class")
        );
    }
}

#[test]
fn output_writer_refuses_stale_paths_and_removes_incomplete_pair() {
    let dir = tempfile::tempdir().unwrap();
    let seed = dir.path().join("unrelated");
    std::fs::write(&seed, "keep").unwrap();
    std::os::unix::fs::symlink(&seed, dir.path().join(REPORT_MD)).unwrap();
    assert!(write_outputs(&report(0, false), dir.path()).is_err());
    assert!(!dir.path().join(REPORT_JSON).exists());
    assert_eq!(std::fs::read_to_string(&seed).unwrap(), "keep");
    clear_outputs(dir.path()).unwrap();
    clear_outputs(dir.path()).unwrap();
    write_outputs(&report(0, false), dir.path()).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join(REPORT_JSON)).unwrap(),
        report(0, false).to_json().unwrap()
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join(REPORT_MD)).unwrap(),
        report(0, false).to_markdown()
    );
}

#[test]
fn report_corpus_rejects_a_path_an_invalid_pin_and_a_repeat() {
    use crate::scoreboard::{corpus::load_corpora, golden::load_golden};

    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("scoreboard");
    let mut spec = load_corpora(&data.join("corpora.toml"))
        .unwrap()
        .into_iter()
        .find(|spec| spec.name == "skim")
        .unwrap();
    let golden = load_golden(&data.join("golden/skim.toml")).unwrap();
    let file = TaskFile::load(&data.join("rivals/tasks/skim.toml"), &spec, &golden).unwrap();
    let mut metadata = Provenance::default();
    let name = std::mem::replace(&mut spec.name, "/outside/clone".into());
    assert_eq!(
        metadata
            .record_corpus(&spec, &file)
            .map_err(|err| err.to_string()),
        Err("unknown report corpus".into())
    );
    spec.name = name;
    let pin = std::mem::replace(&mut spec.commit, "abc".into());
    assert_eq!(
        metadata
            .record_corpus(&spec, &file)
            .map_err(|err| err.to_string()),
        Err("invalid report corpus pin".into())
    );
    spec.commit = pin;
    metadata.record_corpus(&spec, &file).unwrap();
    assert_eq!(metadata.cases.len(), file.tasks().len());
    assert_eq!(
        metadata
            .record_corpus(&spec, &file)
            .map_err(|err| err.to_string()),
        Err("duplicate report corpus".into())
    );
}

#[test]
fn report_corpus_rejects_a_task_count_that_differs_from_the_shared_table() {
    use crate::scoreboard::{corpus::load_corpora, golden::load_golden};

    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("scoreboard");
    let spec = load_corpora(&data.join("corpora.toml"))
        .unwrap()
        .into_iter()
        .find(|spec| spec.name == "skim")
        .unwrap();
    let golden = load_golden(&data.join("golden/skim.toml")).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("empty.toml");
    fs::write(
        &file,
        format!("corpus = \"skim\"\ncommit = {:?}\n", spec.commit),
    )
    .unwrap();
    let tasks = TaskFile::load(&file, &spec, &golden).unwrap();
    assert_eq!(
        Provenance::default()
            .record_corpus(&spec, &tasks)
            .err()
            .map(|e| e.to_string()),
        Some("task counts differ for skim: [(0, 0), (0, 0), (0, 0), (0, 0)]".into())
    );
}

#[test]
fn output_cleanup_never_removes_a_directory_or_replaces_an_existing_json() {
    let dir = tempfile::tempdir().unwrap();
    let json = dir.path().join(REPORT_JSON);
    fs::create_dir(&json).unwrap();
    assert_eq!(
        clear_outputs(dir.path()).err().map(|e| e.to_string()),
        Some("remove previous rivals.json".into())
    );
    assert!(json.is_dir());
    fs::remove_dir(&json).unwrap();
    fs::write(&json, "prior").unwrap();
    assert_eq!(
        write_outputs(&report(0, false), dir.path())
            .err()
            .map(|e| e.to_string()),
        Some("publish rivals.json".into())
    );
    assert_eq!(fs::read_to_string(&json).unwrap(), "prior");
    assert!(!dir.path().join(REPORT_MD).exists());
}
