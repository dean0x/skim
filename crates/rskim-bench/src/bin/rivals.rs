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
