//! Verify inputs, run one trial per selected arm and task, and publish only after clone checks.

use std::{
    collections::BTreeSet,
    io,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use rskim_research::clone::{
    CappedOutput, exchange_with_timeout_capped, output_with_timeout_capped,
};

use super::{
    arms::{Arm, Class, Invocation, Language, VerifiedArm},
    parse::{ArmError, SkimHolderExclusions, has_call_response, parse_output},
    report::{Case, Provenance, Report, Trial, clear_outputs, write_outputs},
    rg_scope,
    sandbox::{CloneGuard, RivalSandbox},
    score::score,
    tasks::{TaskFile, Truth},
    tokens::measure,
    tools::{Platform, ToolArm, ToolPins, VerifiedSkim, VerifiedTool},
};
use crate::scoreboard::{
    corpus::{CorpusSpec, load_corpora},
    golden::load_golden,
    universe::{GitIsolation, TextUniverse, text_universe},
};

// See the full seen-task measurements in scoreboard/rivals/pins-transcript.md.
const TIMEOUT_SECS: u64 = 8;
const OUTPUT_BYTES: usize = 4 * 353_288;

pub struct Run<'a> {
    pub skim_bin: &'a Path,
    pub tools_dir: &'a Path,
    pub corpus_dir: &'a Path,
    /// Scoreboard data root. It contains corpora.toml, golden/, and rivals/tasks/.
    pub data_dir: &'a Path,
    pub out: &'a Path,
    /// An empty selection runs every arm.
    pub arms: &'a [Arm],
}

/// Refuse to publish if any harness check fails. Individual arm errors are rows.
pub fn run(options: &Run<'_>) -> Result<()> {
    run_with_pins(options, ToolPins::load)
}

/// Keep fixture pins out of the production CLI.
#[cfg(feature = "test-utils")]
pub fn run_fixture(options: &Run<'_>, pin_file: &Path) -> Result<()> {
    run_with_pins(options, || {
        ToolPins::parse(&std::fs::read_to_string(pin_file)?)
    })
}

/// Resolve the existing part before comparing destinations. A new directory
/// can have a parent that is a link into an existing corpus.
fn destination(path: &Path) -> Result<PathBuf> {
    let path = std::path::absolute(path)?;
    for parent in path.ancestors() {
        match parent.symlink_metadata() {
            Ok(_) => {
                let rest = path.strip_prefix(parent)?;
                ensure!(
                    rest.components().all(|c| matches!(c, Component::Normal(_))),
                    "invalid directory suffix"
                );
                return Ok(parent.canonicalize()?.join(rest));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        }
    }
    anyhow::bail!("directory has no existing parent")
}

fn report_destination(options: &Run<'_>) -> Result<PathBuf> {
    let out = destination(options.out)?;
    ensure!(
        !out.starts_with(destination(options.corpus_dir)?),
        "report directory must be outside the corpus store"
    );
    Ok(out)
}

fn run_with_pins(options: &Run<'_>, pins: impl FnOnce() -> Result<ToolPins>) -> Result<()> {
    clear_outputs(&report_destination(options)?)?;
    let platform = Platform::current()?;
    let sandbox = RivalSandbox::new()?;
    let selected = Arm::ALL.as_slice();
    let selected = if options.arms.is_empty() {
        selected
    } else {
        options.arms
    };
    let mut provenance = Provenance::default();
    let tools = verify_tools(
        options,
        selected,
        &pins()?,
        platform,
        &sandbox,
        &mut provenance,
    )?;
    let git = GitIsolation::new(sandbox.root().join("home"));
    let mut trials = Vec::new();
    for spec in load_corpora(&options.data_dir.join("corpora.toml")).context("load corpus pins")? {
        let file = format!("{}.toml", spec.name);
        let lang = language(&spec)?;
        let golden = load_golden(&options.data_dir.join("golden").join(&file))?;
        let tasks = TaskFile::load(
            &options.data_dir.join("rivals/tasks").join(file),
            &spec,
            &golden,
        )?;
        provenance.record_corpus(&spec, &tasks)?;
        let (clone, (universe, ignored)) =
            CloneGuard::enter_after(options.corpus_dir, &spec, &sandbox, |root| {
                let universe = text_universe(root, &git).context("load verified text universe")?;
                tasks.verify(&universe)?;
                let ignored = if selected.contains(&Arm::Rg) {
                    rg_scope::ignored_paths(&tasks, root, &sandbox)?
                } else {
                    BTreeSet::new()
                };
                Ok((universe, ignored))
            })?;
        let work = CorpusTrials {
            spec: &spec,
            lang,
            root: clone.root(),
            universe: &universe,
            ignored: &ignored,
        };
        let result = work.run(&tasks, &tools, &mut trials);
        // Always take the checked restore path, even after an error. A clone
        // failure takes precedence over an error in an arm or in the scorer.
        clone.finish()?;
        result?;
    }
    let report = Report::new(provenance, trials)?;
    write_outputs(&report, &report_destination(options)?)
}

fn language(spec: &CorpusSpec) -> Result<Language> {
    Language::ALL
        .into_iter()
        .find(|lang| lang.name() == spec.language)
        .context("unsupported rivals corpus language")
}

enum Tool<'a> {
    Skim(VerifiedSkim<'a>),
    Rival(Arm, VerifiedTool<'a>),
}

impl Tool<'_> {
    fn arm(&self) -> Arm {
        match self {
            Self::Skim(_) => Arm::Skim,
            Self::Rival(arm, _) => *arm,
        }
    }

    fn binary(&self) -> VerifiedArm<'_, '_> {
        match self {
            Self::Skim(tool) => VerifiedArm::Skim(tool),
            Self::Rival(_, tool) => VerifiedArm::Rival(tool),
        }
    }
}

fn verify_tools<'a>(
    options: &Run<'_>,
    selected: &[Arm],
    pins: &ToolPins,
    platform: Platform,
    sandbox: &'a RivalSandbox,
    provenance: &mut Provenance,
) -> Result<Vec<Tool<'a>>> {
    let root = sandbox.root();
    ensure!(selected.len() <= Arm::ALL.len(), "invalid arm selection");
    let mut tools = Vec::with_capacity(selected.len());
    for &arm in selected {
        ensure!(
            !tools.iter().any(|tool: &Tool<'_>| tool.arm() == arm),
            "duplicate arm selection"
        );
        let pin_arm = match arm {
            Arm::Skim => {
                let tool =
                    VerifiedSkim::verify(options.skim_bin, sandbox, root).context("verify skim")?;
                provenance.record_skim(&tool);
                tools.push(Tool::Skim(tool));
                continue;
            }
            Arm::Rg => ToolArm::Rg,
            Arm::AstGrep => ToolArm::AstGrep,
            Arm::Probe => ToolArm::Probe,
            Arm::Fff => ToolArm::Fff,
        };
        let pin = pins.pin(pin_arm, platform);
        let tool = pin
            .verify(options.tools_dir, sandbox, root)
            .with_context(|| format!("verify {}", arm.name()))?;
        provenance.record_rival(pin)?;
        tools.push(Tool::Rival(arm, tool));
    }
    Ok(tools)
}

struct CorpusTrials<'a> {
    spec: &'a CorpusSpec,
    lang: Language,
    root: &'a Path,
    universe: &'a TextUniverse,
    ignored: &'a BTreeSet<&'a str>,
}

impl CorpusTrials<'_> {
    fn run(&self, tasks: &TaskFile<'_>, tools: &[Tool<'_>], trials: &mut Vec<Trial>) -> Result<()> {
        for task in tasks.tasks() {
            let case = Case::for_task(self.spec, task);
            let excluded = SkimHolderExclusions::for_task(task, self.universe)?;
            let class = Class::from(task.truth());
            for tool in tools {
                let arm = tool.arm();
                if !arm.supports(class) {
                    continue;
                }
                let invocation = Invocation::new(arm, class, self.lang, task.query())?;
                let command = invocation.command(tool.binary(), self.root)?;
                let (capture, duration) = capture_trial(command, &invocation);
                let mut scope = None;
                let outcome = match capture {
                    Ok(output) => {
                        match parse_output(&invocation, self.root, self.universe, &output) {
                            Ok(super::parse::Parsed { answer, budget }) => {
                                if let (Arm::Rg, Truth::Multi { sites }) = (arm, task.truth()) {
                                    scope = Some(rg_scope::check(sites, &answer, self.ignored));
                                }
                                let counts = measure(budget, &output.stderr)?;
                                Ok((
                                    score(arm, task, &answer, counts.stdout, &excluded),
                                    counts.stderr_tokens,
                                ))
                            }
                            Err(error) => Err(error),
                        }
                    }
                    Err(error) => match capture_arm_error(&error) {
                        Some(error) => Err(error),
                        None => return Err(error).context("arm execution failed"),
                    },
                };
                trials.push(Trial::new(case.clone(), arm, outcome, duration).with_rg_scope(scope));
            }
        }
        Ok(())
    }
}

fn capture_trial(
    mut command: Command,
    invocation: &Invocation<'_>,
) -> (Result<CappedOutput>, Duration) {
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    let label = invocation.arm().name();
    let input = invocation.stdin();
    let start = Instant::now();
    let capture = match input {
        Some(input) => {
            command.stdin(Stdio::piped());
            exchange_with_timeout_capped(
                command,
                label,
                TIMEOUT_SECS,
                OUTPUT_BYTES,
                input,
                has_call_response,
            )
        }
        None => output_with_timeout_capped(command, label, TIMEOUT_SECS, OUTPUT_BYTES),
    };
    (capture, start.elapsed())
}

/// Keep a deadline error in its trial row. Other capture errors stop the run.
fn capture_arm_error(error: &anyhow::Error) -> Option<ArmError> {
    (error.downcast_ref::<io::Error>()?.kind() == io::ErrorKind::TimedOut)
        .then_some(ArmError::Timeout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_timed_out_io_error_produces_a_timeout_row() {
        let timeout = io::Error::from(io::ErrorKind::TimedOut).into();
        let arm_error = capture_arm_error(&timeout);
        assert_eq!(arm_error, Some(ArmError::Timeout));
        assert_eq!(
            arm_error.map(|error| error.to_string()).as_deref(),
            Some("timeout")
        );

        let other = io::Error::new(io::ErrorKind::PermissionDenied, "tool timed out").into();
        assert_eq!(capture_arm_error(&other), None);
    }

    #[cfg(unix)]
    #[test]
    fn fff_classifies_an_early_exit_from_the_child_capture() -> Result<()> {
        use crate::scoreboard::test_support::FixtureRepo;

        let repo = FixtureRepo::new();
        let root = repo.root();
        let universe = text_universe(root, &GitIsolation::new(repo.home()))?;
        let invocation = Invocation::new(Arm::Fff, Class::Lookup, Language::Rust, "lookup")?;

        for (code, stderr, expected) in [
            (23, "server diagnostic", ArmError::Exit(23)),
            (0, "", ArmError::Parse { byte: 0 }),
        ] {
            let mut cmd = Command::new("/bin/sh");
            cmd.args([
                "-c",
                "exec 0<&-; printf '%s' \"$1\" >&2; exit \"$2\"",
                "sh",
                stderr,
            ])
            .arg(code.to_string());
            let (capture, _) = capture_trial(cmd, &invocation);
            let output = capture?;
            assert_eq!(output.status.code(), Some(code));
            assert_eq!(output.stderr, stderr.as_bytes());
            assert!(output.stdout.is_empty());
            assert_eq!(
                parse_output(&invocation, root, &universe, &output).err(),
                Some(expected)
            );
        }
        Ok(())
    }
}
