use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(about = "Compare code search tools on pinned corpora")]
struct Cli {
    #[command(subcommand)]
    command: Action,
}

#[derive(Subcommand)]
enum Action {
    /// Install the pinned comparison tools for this build target.
    Fetch {
        #[arg(long)]
        out: PathBuf,
    },
    /// Compare tools on the frozen tasks and write both reports.
    #[cfg(unix)]
    Run(RunArgs),
}

#[cfg(unix)]
#[derive(clap::Args)]
struct RunArgs {
    #[arg(long)]
    skim_bin: PathBuf,
    #[arg(long)]
    tools_dir: PathBuf,
    #[arg(long, default_value = rskim_bench::rivals::sandbox::DEFAULT_CORPUS_DIR)]
    corpus_dir: PathBuf,
    /// Scoreboard data root (corpora.toml, golden/, and rivals/tasks/).
    #[arg(long)]
    data_dir: PathBuf,
    #[arg(long, default_value = "target/rivals")]
    out: PathBuf,
    /// Local subset of arms, separated by commas. The default runs all arms.
    #[arg(long, value_delimiter = ',')]
    arms: Vec<rskim_bench::rivals::arms::Arm>,
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(error) => {
            let failed = error.use_stderr();
            let _diagnostic = error.print();
            return if failed {
                ExitCode::from(2)
            } else {
                ExitCode::SUCCESS
            };
        }
    };
    let result = match cli.command {
        Action::Fetch { out } => fetch(&out),
        #[cfg(unix)]
        Action::Run(args) => {
            rskim_bench::rivals::pipeline::run(&rskim_bench::rivals::pipeline::Run {
                skim_bin: &args.skim_bin,
                tools_dir: &args.tools_dir,
                corpus_dir: &args.corpus_dir,
                data_dir: &args.data_dir,
                out: &args.out,
                arms: &args.arms,
            })
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _diagnostic = writeln!(io::stderr().lock(), "rivals: {error:#}");
            ExitCode::from(2)
        }
    }
}

#[cfg(unix)]
fn fetch(out: &Path) -> anyhow::Result<()> {
    rskim_bench::rivals::fetch::fetch(out)
}

#[cfg(not(unix))]
fn fetch(_out: &Path) -> anyhow::Result<()> {
    anyhow::bail!("unsupported platform; use linux-x86_64 or macos-aarch64")
}
