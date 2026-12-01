use clap::{Parser, Subcommand};
use model_artifact_index::{scan, verify, Index, ScanOptions};
use std::{path::PathBuf, process::ExitCode};
#[derive(Parser)]
#[command(
    name = "model-artifact-index",
    about = "Bounded local model artifact inventory and integrity index"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Scan {
        root: PathBuf,
        #[arg(long, default_value = "model-index.json")]
        index: PathBuf,
        #[arg(long, default_value = "report.json")]
        report: PathBuf,
        #[arg(long, default_value_t = 32)]
        max_depth: usize,
        #[arg(long, default_value_t = 1099511627776)]
        max_bytes: u64,
        #[arg(long)]
        follow_symlinks: bool,
    },
    Verify {
        report: PathBuf,
    },
}
fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(ok) => {
            if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(2)
            }
        }
        Err(e) => {
            eprintln!("model-artifact-index: {e}");
            ExitCode::FAILURE
        }
    }
}
fn run(cli: Cli) -> Result<bool, Box<dyn std::error::Error>> {
    match cli.command {
        Command::Scan {
            root,
            index,
            report,
            max_depth,
            max_bytes,
            follow_symlinks,
        } => {
            let previous = Index::load(&index)?;
            let options = ScanOptions {
                max_depth,
                max_bytes,
                follow_symlinks,
                ..ScanOptions::default()
            };
            let (result, next) = scan(&root, &previous, &options)?;
            next.save(&index)?;
            std::fs::write(report, serde_json::to_vec_pretty(&result)?)?;
            Ok(verify(&result))
        }
        Command::Verify { report } => {
            let value: model_artifact_index::Report =
                serde_json::from_slice(&std::fs::read(report)?)?;
            Ok(verify(&value))
        }
    }
}
