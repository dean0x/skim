//! Keep the live report separate from the merge and release gates.
//!
//! Check the workflow's plain block layout. The checks do not parse YAML.

#![allow(clippy::expect_used, clippy::panic)]

use std::{fs, path::Path};

use regex::Regex;

const WORKFLOWS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../../.github/workflows");
const CHECKOUT: &str = "uses: actions/checkout@3d3c42e5aac5ba805825da76410c181273ba90b1 # v7.0.1";
const FETCH: &str = r#"run: target/debug/rivals fetch --out "$RUNNER_TEMP/rivals-tools""#;
const ROOT_KEYS: [&str; 5] = ["concurrency", "jobs", "name", "on", "permissions"];

fn read(name: &str) -> String {
    let path = Path::new(WORKFLOWS).join(name);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid test pattern")
}

fn root_keys(workflow: &str) -> Vec<&str> {
    let mut keys: Vec<_> = workflow
        .lines()
        .filter(|line| !line.is_empty() && !line.starts_with([' ', '\t', '#']))
        .map(|line| line.split_once(':').expect("plain root key and colon").0)
        .collect();
    keys.sort_unstable();
    keys
}

fn block<'a>(text: &'a str, key: &str) -> &'a str {
    let pattern = regex(&format!(r"(?m)^{key}:\n((?:[ \t#][^\n]*\n|\n)*)"));
    let mut blocks = pattern.captures_iter(text);
    let content = blocks.next().expect("required top-level block");
    assert!(blocks.next().is_none(), "duplicate top-level {key} block");
    content.get(1).expect("block body").as_str().trim_end()
}

fn steps(workflow: &str) -> Vec<&str> {
    let (_, body) = workflow.split_once("\n    steps:\n").expect("job steps");
    let steps: Vec<_> = regex(r"(?m)^      - ")
        .split(body)
        .skip(1)
        .map(str::trim_end)
        .collect();
    assert_eq!(steps.len(), 12, "only the expected steps may run");
    steps
}

fn step<'a>(steps: &[&'a str], name: &str) -> &'a str {
    let header = format!("name: {name}\n        ");
    let mut matches = steps.iter().filter_map(|step| step.strip_prefix(&header));
    let body = matches.next().expect(name);
    assert!(matches.next().is_none(), "duplicate step: {name}");
    body
}

#[test]
fn workflow_has_only_expected_root_keys() {
    assert_eq!(root_keys(&read("rivals.yml")), ROOT_KEYS);
}

#[test]
fn root_key_check_rejects_extra_workflow_blocks() {
    let workflow = read("rivals.yml");
    for extra in ["env:\n  FOO: bar\n", "defaults:\n  run:\n    shell: sh\n"] {
        let modified = format!("{extra}{workflow}");
        assert_ne!(
            root_keys(&modified),
            ROOT_KEYS,
            "accepted extra block: {extra}"
        );
    }
}

#[test]
fn triggers_only_on_weekly_schedule_manual_dispatch_and_two_paths() {
    let workflow = read("rivals.yml");
    let events = block(&workflow, "on");
    assert!(
        regex(concat!(
            r"\A  schedule:\n    - cron: '[0-5]?[0-9] (?:[01]?[0-9]|2[0-3]) \* \* [0-6]'\n",
            r"  workflow_dispatch:\n  pull_request:\n    paths:\n",
            r"      - '\.github/workflows/rivals\.yml'\n",
            r"      - 'crates/rskim-bench/scoreboard/rivals/tools\.toml'\z",
        ))
        .is_match(events),
        "unexpected triggers: {events}"
    );
}

#[test]
fn job_has_read_only_permissions_a_timeout_and_no_dependencies() {
    let workflow = read("rivals.yml");
    assert_eq!(block(&workflow, "permissions"), "  contents: read");
    assert!(
        regex(r"\A  group: rivals-\$\{\{ github\.ref \}\}\n  cancel-in-progress: true\z")
            .is_match(block(&workflow, "concurrency"))
    );
    assert!(
        regex(concat!(
            r"(?m)^jobs:\n  report:\n    name: Rivals Report \(INFO\)\n",
            r"    runs-on: ubuntu-latest\n(?:    #[^\n]*\n)?",
            r"    timeout-minutes: [1-9][0-9]*\n    steps:$",
        ))
        .is_match(&workflow),
        "expected a bounded Linux report job"
    );
    assert!(!regex(r"(?m)^[ ]+(?:needs|permissions):").is_match(&workflow));
    assert!(!regex(r"(?i)\bsecrets\b").is_match(&workflow));
}

#[test]
fn checkout_does_not_persist_credentials_and_all_actions_use_versioned_shas() {
    let workflow = read("rivals.yml");
    let steps = steps(&workflow);
    assert_eq!(
        steps.first().copied(),
        Some(format!("{CHECKOUT}\n        with:\n          persist-credentials: false").as_str())
    );
    let uses = regex(r"(?m)^ *(?:- )?uses: (.*)$");
    let pinned = regex(concat!(
        r"\Aactions/(?:(?:checkout|upload-artifact)@[a-f0-9]{40} # v7|cache@[a-f0-9]{40} # v6)",
        r"\.[0-9]+\.[0-9]+\z",
    ));
    let actions: Vec<_> = uses
        .captures_iter(&workflow)
        .map(|c| c[1].to_owned())
        .collect();
    assert_eq!(actions.len(), 6, "one checkout, four caches and one upload");
    assert_eq!(
        actions
            .iter()
            .filter(|a| a.starts_with("actions/checkout@"))
            .count(),
        1
    );
    for action in actions {
        assert!(
            pinned.is_match(&action),
            "action has no versioned SHA: {action}"
        );
    }
}

#[test]
fn job_installs_the_shared_rust_pin_builds_both_bins_and_runs_all_arms() {
    let workflow = read("rivals.yml");
    let steps = steps(&workflow);
    let run_steps: Vec<_> = steps
        .iter()
        .filter(|step| step.contains("\n        run:"))
        .copied()
        .collect();
    assert_eq!(run_steps.len(), 6, "only the expected scripts may run");
    for script in run_steps {
        let run = script.split_once("\n        run:").expect("run key").1;
        assert!(
            !run.contains("${{"),
            "pass expressions through env, not run"
        );
    }
    assert_eq!(
        step(&steps, "Install the pinned Rust toolchain"),
        r#"run: |
          V=$(sed -nE 's/^[ ]+toolchain:[ ]+(.*)$/\1/p' .github/actions/setup-rust/action.yml)
          if [[ ! "$V" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
            printf '%s\n' 'Expected one numeric toolchain pin in setup-rust/action.yml.' >&2
            exit 1
          fi
          rustup toolchain install "$V" --profile minimal
          rustup default "$V""#,
        "read and validate the shared pin before rustup"
    );
    assert_eq!(
        step(&steps, "Build skim"),
        "run: cargo build --release -p rskim"
    );
    assert_eq!(
        step(&steps, "Build rivals"),
        "run: cargo build -p rskim-bench --features rivals --bin rivals"
    );
    assert_eq!(step(&steps, "Fetch the pinned comparison tools"), FETCH);
    assert_eq!(workflow.matches("target/debug/rivals fetch").count(), 1);
    assert_eq!(
        step(&steps, "Run all arms"),
        concat!(
            "run: |\n",
            "          target/debug/rivals run --skim-bin target/release/skim \\\n",
            "            --data-dir crates/rskim-bench/scoreboard \\\n",
            "            --tools-dir \"$RUNNER_TEMP/rivals-tools\" --out target/rivals",
        )
    );
}

#[test]
fn builds_follow_cache_restore_and_publication_follows_the_report() {
    let workflow = read("rivals.yml");
    let steps = steps(&workflow);
    let headers: Vec<_> = steps
        .iter()
        .map(|step| step.lines().next().expect("step header"))
        .collect();
    // The four caches can appear in any order. All must precede the builds.
    assert_eq!(headers[1], "name: Install the pinned Rust toolchain");
    assert!(headers[2..6].iter().all(|h| h.starts_with("name: Cache ")));
    assert_eq!(
        headers[6..],
        [
            "name: Build skim",
            "name: Build rivals",
            "name: Fetch the pinned comparison tools",
            "name: Run all arms",
            "name: Publish the step summary",
            "name: Upload the rivals report",
        ]
    );
}

#[test]
fn caches_use_only_rivals_keys_and_do_not_store_reports() {
    let workflow = read("rivals.yml");
    let steps = steps(&workflow);
    let caches = [
        (
            "Cache cargo registry",
            "path: ~/.cargo/registry",
            "${{ runner.os }}-rivals-cargo-registry",
        ),
        (
            "Cache cargo index",
            "path: ~/.cargo/git",
            "${{ runner.os }}-rivals-index",
        ),
        (
            "Cache cargo build",
            "path: |\n            target/debug\n            target/release",
            "${{ runner.os }}-rivals-build-${{ hashFiles('Cargo.lock') }}",
        ),
        (
            "Cache rivals corpora",
            "path: .bench-corpus/rivals",
            "rivals-corpora-${{ hashFiles('crates/rskim-bench/scoreboard/corpora.toml') }}",
        ),
    ];
    let cache = regex(
        r"\Auses: actions/cache@[a-f0-9]{40} # v6\.[0-9]+\.[0-9]+\n        with:\n          ",
    );
    for (name, path, key) in caches {
        let body = step(&steps, name);
        let fields = cache.find(body).expect("pinned cache action").end();
        assert_eq!(&body[fields..], format!("{path}\n          key: {key}"));
    }
}

#[test]
fn workflow_publishes_a_summary_and_retains_the_artifact_for_30_days() {
    let workflow = read("rivals.yml");
    let steps = steps(&workflow);
    assert!(
        regex(concat!(
            r"\Aif: always\(\)\n        run: \|\n",
            r"          if \[ -f target/rivals/rivals\.md \]; then\n",
            r#"            cat target/rivals/rivals\.md >> "\$GITHUB_STEP_SUMMARY"\n"#,
            r"          else\n",
            r#"            printf '%s\\n' '[^'\n]+' >> "\$GITHUB_STEP_SUMMARY"\n"#,
            r"          fi\z",
        ))
        .is_match(step(&steps, "Publish the step summary")),
        "publish the summary even if the report is absent"
    );
    assert!(regex(concat!(
        r"\Aif: always\(\)\n        uses: actions/upload-artifact@[a-f0-9]{40} # v7\.[0-9]+\.[0-9]+\n",
        r"        with:\n          name: rivals-report\n          path: target/rivals\n",
        r"          if-no-files-found: warn\n          retention-days: 30\z",
    )).is_match(step(&steps, "Upload the rivals report")), "upload only the report directory and retain it for 30 days");
}

#[test]
fn release_workflow_does_not_call_rivals_and_is_not_reusable() {
    let release = read("release.yml");
    assert!(!regex(r"(?i)rivals|workflow_call").is_match(&release));
}
