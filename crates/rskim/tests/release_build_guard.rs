//! Keep the proxy opt-in across release channels. Read the workflows' block
//! layout and direct commands; do not treat shell scripts as workflow text.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::sync::LazyLock;

use regex::Regex;

const BUILD_COMMANDS: [&str; 3] = [
    "cargo build --release --target ${{ matrix.target }} -p rskim",
    "cross build --release --target ${{ matrix.target }} -p rskim",
    "cargo build --release -p rskim",
];
const ABSENCE_CHECK: &str = "scripts/ci/check-proxy-absent.sh";

fn read_repo_file(relative: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join(relative);
    fs::read_to_string(&path).unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("valid guard pattern")
}

fn only<T>(mut matches: impl Iterator<Item = T>, label: &str) -> T {
    let value = matches.next().unwrap_or_else(|| panic!("missing {label}"));
    assert!(matches.next().is_none(), "duplicate {label}");
    value
}

fn job_steps<'a>(workflow: &'a str, job: &str) -> Vec<&'a str> {
    static JOBS: LazyLock<Regex> = LazyLock::new(|| regex(r"(?m)^  ([\w-]+):[ \t]*\r?$"));
    static STEPS: LazyLock<Regex> = LazyLock::new(|| regex(r"(?m)^      - "));
    let jobs = workflow.split_once("\njobs:").expect("jobs block").1;
    let header = only(
        JOBS.captures_iter(jobs)
            .filter(|capture| &capture[1] == job),
        job,
    );
    let body = &jobs[header.get(0).expect("job header").end()..];
    let body = JOBS.split(body).next().expect("job body");
    let steps = body.split_once("\n    steps:").expect("job steps").1;
    STEPS.split(steps).skip(1).collect()
}

fn step<'a>(steps: &[&'a str], name: &str) -> &'a str {
    only(
        steps.iter().copied().filter(|step| {
            step.lines()
                .next()
                .and_then(|line| line.strip_prefix("name: "))
                .is_some_and(|heading| heading.trim_matches(['\'', '"']) == name)
        }),
        name,
    )
}

fn run_lines(step: &str) -> impl Iterator<Item = &str> {
    // `run` can be the first step field or a field below `name` or `if`.
    // A continuation can start one space deeper than the eight-space `run` key.
    static RUN: LazyLock<Regex> =
        LazyLock::new(|| regex(r"(?m)(?:\A|^ {8})run:[ \t]*(.*(?:\n(?: {9}.*|[ \t]*\r?$))*)"));
    RUN.captures_iter(step).flat_map(|capture| {
        let value = capture.get(1).expect("run value").as_str().trim();
        // Only `|` preserves line breaks. Keep all other scalars whole so a
        // feature flag on the next line cannot hide from the exact comparison.
        let (scalar, block) = match value.split_once('\n') {
            Some((header, body)) if header.starts_with('|') => (None, body),
            _ => (Some(value), ""),
        };
        scalar.into_iter().chain(
            block
                .lines()
                .map(str::trim)
                .filter(|line| !line.is_empty() && !line.starts_with('#')),
        )
    })
}

fn allowed_build(command: &str) -> bool {
    BUILD_COMMANDS.contains(&command)
}

fn is_build_command(line: &str) -> bool {
    // Read the first positional token after Cargo's global options. An option
    // value can also be a word such as `build`.
    static CARGO_COMMAND: LazyLock<Regex> = LazyLock::new(|| {
        regex(
            r#"(?x)\b(?:cargo|cross)\s+
            (?:
                (?:--config|--color|-C|-Z)\s+(?:'[^']*'|"[^"]*"|[^\s;&|]+)\s+
                | [+-][^\s;&|]+\s+
            )*
            ([^\s;&|]+)"#,
        )
    });
    static FEATURES: LazyLock<Regex> =
        LazyLock::new(|| regex(r"\s(?:--features(?:[=\s]|$)|--all-features(?:\s|$)|-F)"));
    CARGO_COMMAND
        .captures_iter(line)
        .any(|command| match &command[1] {
            "build" | "b" | "rustc" => true,
            // The release job installs cross without feature flags. Count installs
            // that select features because they can build a proxy binary.
            "install" => {
                let args = &line[command.get(0).expect("Cargo command").end()..];
                FEATURES.is_match(args.split([';', '&', '|']).next().unwrap_or_default())
            }
            _ => false,
        })
}

fn assert_build_commands(steps: &[&str], expected: &[(&str, &str)]) {
    for &(name, expected_command) in expected {
        let command = only(run_lines(step(steps, name)), name);
        assert!(
            allowed_build(command),
            "{name}: unexpected build command: {command}"
        );
        assert_eq!(command, expected_command, "{name}");
    }
    let builds: Vec<_> = steps
        .iter()
        .flat_map(|step| run_lines(step))
        .filter(|line| is_build_command(line))
        .collect();
    assert_eq!(
        builds.len(),
        expected.len(),
        "unexpected additional build commands: {builds:?}"
    );
}

#[test]
fn release_and_ci_build_only_the_default_binary() {
    let release = read_repo_file(".github/workflows/release.yml");
    let ci = read_repo_file(".github/workflows/ci.yml");
    assert_build_commands(
        &job_steps(&release, "build"),
        &[
            ("Build (native)", BUILD_COMMANDS[0]),
            ("Build (cross-compile)", BUILD_COMMANDS[1]),
        ],
    );
    assert_build_commands(
        &job_steps(&ci, "build"),
        &[("Build release binary", BUILD_COMMANDS[2])],
    );
}

#[test]
fn build_allowlist_rejects_each_feature_flag_spelling() {
    for command in BUILD_COMMANDS {
        assert!(allowed_build(command));
        for flag in [
            "--features proxy",
            "--features=proxy",
            "-F proxy",
            "--features rskim/proxy",
            r#"--features "x proxy""#,
            "--all-features",
        ] {
            for separator in [" ", "\n          "] {
                let modified = format!("        run: {command}{separator}{flag}\n");
                let parsed = only(run_lines(&modified), "modified build");
                assert!(!allowed_build(parsed), "accepted {modified}");
            }
        }
    }
}

fn assert_with_extra_build_step(command: &str) {
    let build = format!("name: Build\n        run: {}\n", BUILD_COMMANDS[2]);
    let extra = format!("run: {command}");
    assert_build_commands(&[&build, &extra], &[("Build", BUILD_COMMANDS[2])]);
}

#[test]
#[should_panic(expected = "unexpected additional build commands")]
fn an_extra_build_with_global_options_fails_the_guard() {
    assert_with_extra_build_step(
        "cargo +stable --locked build --release -p rskim --features proxy",
    );
}

#[test]
#[should_panic(expected = "unexpected additional build commands")]
fn an_extra_build_with_config_fails_the_guard() {
    assert_with_extra_build_step("cargo --config profile.release.lto=true build -p rskim");
}

#[test]
#[should_panic(expected = "unexpected additional build commands")]
fn an_extra_build_with_color_fails_the_guard() {
    assert_with_extra_build_step("cargo --color always build -p rskim");
}

#[test]
#[should_panic(expected = "unexpected additional build commands")]
fn an_extra_rustc_build_fails_the_guard() {
    assert_with_extra_build_step("cargo rustc --release -p rskim --features proxy");
}

#[test]
#[should_panic(expected = "unexpected additional build commands")]
fn an_install_with_proxy_fails_the_guard() {
    assert_with_extra_build_step("cargo install --path crates/rskim --features proxy");
}

#[test]
fn non_build_commands_pass_the_guard() {
    for command in [
        "cargo install cross --version 0.2.5",
        "cargo --config build check -p rskim",
        "cargo test -p rskim --features proxy",
    ] {
        assert_with_extra_build_step(command);
    }
}

fn assert_absence_checks(steps: &[&str], expected: &[(&str, &str)]) {
    for &(name, args) in expected {
        let call = only(
            run_lines(step(steps, name)).filter(|line| line.contains(ABSENCE_CHECK)),
            name,
        );
        assert_eq!(call, format!("bash {ABSENCE_CHECK} {args}"), "{name}");
    }
    let count = steps
        .iter()
        .flat_map(|step| run_lines(step))
        .filter(|line| line.contains(ABSENCE_CHECK))
        .count();
    assert_eq!(count, expected.len(), "check calls in the build job");
}

#[test]
fn every_release_runner_and_ci_check_proxy_absence() {
    let release = read_repo_file(".github/workflows/release.yml");
    let ci = read_repo_file(".github/workflows/ci.yml");
    assert_absence_checks(
        &job_steps(&release, "build"),
        &[
            ("Smoke test (native)", r#""$BINARY""#),
            ("Smoke test (Windows)", r#""$BINARY""#),
            (
                "Smoke test (ARM64 Linux glibc via QEMU)",
                r#"qemu-aarch64-static "$BINARY""#,
            ),
            (
                "Smoke test (ARM64 Linux musl via QEMU)",
                r#"qemu-aarch64-static "$BINARY""#,
            ),
        ],
    );
    assert_absence_checks(
        &job_steps(&ci, "build"),
        &[("Smoke test", "./target/release/skim")],
    );
}

#[test]
fn release_and_prep_keep_the_seven_published_crates() {
    let release = read_repo_file(".github/workflows/release.yml");
    let prep = read_repo_file("scripts/release-prep.sh");
    let jobs = job_steps(&release, "publish-crates");
    let list = only(
        run_lines(step(&jobs, "Publish to crates.io"))
            .filter_map(|line| line.strip_prefix("CRATES=")),
        "CRATES assignment",
    );
    let published: Vec<_> = list
        .strip_prefix('"')
        .and_then(|list| list.strip_suffix('"'))
        .expect("quoted CRATES list")
        .split_whitespace()
        .collect();
    let manifest_array = regex(r"(?m)^PUBLISHED_MANIFESTS=\(\r?\n((?:[ \t]+[^\r\n]*\r?\n)*)\)$");
    let manifests = only(
        manifest_array.captures_iter(&prep),
        "PUBLISHED_MANIFESTS array",
    );
    let prepared: Vec<_> = manifests[1]
        .lines()
        .map(|line| {
            line.trim()
                .strip_prefix("\"crates/")
                .and_then(|path| path.strip_suffix("/Cargo.toml\""))
                .expect("quoted crate manifest path")
        })
        .collect();
    let expected = BTreeSet::from([
        "rskim-core",
        "rskim-contract",
        "rskim-llm",
        "rskim-tokens",
        "rskim-compress",
        "rskim-proxy",
        "rskim",
    ]);
    for entries in [published, prepared] {
        assert_eq!(entries.len(), expected.len(), "publish list: {entries:?}");
        assert_eq!(entries.into_iter().collect::<BTreeSet<_>>(), expected);
    }
}

type Features = BTreeMap<String, Vec<String>>;

fn proxy_item_from_default(features: &Features) -> Option<&str> {
    let mut pending = vec!["default"];
    let mut seen = BTreeSet::from(["default"]);
    // Each local feature enters the queue at most once, plus `default` if absent.
    for _ in 0..=features.len() {
        let name = pending.pop()?;
        for item in features.get(name).into_iter().flatten().map(String::as_str) {
            let dependency = item.strip_prefix("dep:").unwrap_or(item);
            let dependency = dependency
                .split_once('/')
                .map_or(dependency, |(name, _)| name);
            if item == "proxy" || dependency.trim_end_matches('?') == "rskim-proxy" {
                return Some(item);
            }
            if features.contains_key(item) && seen.insert(item) {
                pending.push(item);
            }
        }
    }
    assert!(pending.is_empty(), "feature walk exceeded its node count");
    None
}

#[test]
fn default_features_do_not_reach_proxy() {
    let mut manifest: toml::Table = read_repo_file("crates/rskim/Cargo.toml")
        .parse()
        .expect("rskim manifest TOML");
    let features: Features = manifest
        .remove("features")
        .expect("rskim features table")
        .try_into()
        .expect("feature arrays");
    assert!(
        features.contains_key("proxy"),
        "keep the opt-in proxy feature"
    );
    assert_eq!(
        proxy_item_from_default(&features),
        None,
        "a default feature selects the proxy"
    );
}

#[test]
fn default_feature_walk_detects_indirect_proxy_items_and_handles_cycles() {
    let mut features: Features =
        toml::from_str("default = ['a']\na = ['b']\nb = ['a']\nproxy = []")
            .expect("feature fixture");
    assert_eq!(proxy_item_from_default(&features), None);
    for forbidden in [
        "proxy",
        "dep:rskim-proxy",
        "rskim-proxy",
        "rskim-proxy/tls",
        "rskim-proxy?/tls",
    ] {
        features.insert("b".into(), vec!["a".into(), forbidden.into()]);
        assert_eq!(proxy_item_from_default(&features), Some(forbidden));
    }
}

fn default_feature_checks<'a>(steps: &[&'a str]) -> Vec<&'a str> {
    run_lines(step(
        steps,
        "Default-features lint (proxy gated off — #352)",
    ))
    .chain(run_lines(step(
        steps,
        "Default-features gating tests (#352)",
    )))
    .collect()
}

#[test]
fn release_and_ci_run_the_same_default_feature_checks() {
    let release = read_repo_file(".github/workflows/release.yml");
    let ci = read_repo_file(".github/workflows/ci.yml");
    let ci_checks = default_feature_checks(&job_steps(&ci, "build"));
    assert_eq!(
        ci_checks,
        [
            "cargo clippy -p rskim --all-targets -- -D warnings",
            "cargo test -p rskim --bins registry::",
            "cargo test -p rskim --test cli_proxy_gating",
        ]
    );
    assert_eq!(
        default_feature_checks(&job_steps(&release, "test")),
        ci_checks
    );
}
