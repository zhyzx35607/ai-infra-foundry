use clap::{Parser, Subcommand};
use model_artifact_attestor::{canonical_json, parse_manifest, verify, Manifest};
use std::{fs, path::PathBuf, process::ExitCode};
#[derive(Parser)]
#[command(about = "Offline model artifact manifest attestor")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Validate {
        manifest: PathBuf,
    },
    Verify {
        directory: PathBuf,
        manifest: PathBuf,
    },
}
fn run() -> Result<ExitCode, String> {
    match Cli::parse().command {
        Command::Validate { manifest } => {
            let m = parse_manifest(&fs::read_to_string(manifest).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
            println!(
                "{}",
                String::from_utf8(canonical_json(&m).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?
            );
            Ok(ExitCode::SUCCESS)
        }
        Command::Verify {
            directory,
            manifest,
        } => {
            let m: Manifest =
                parse_manifest(&fs::read_to_string(manifest).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            let report = verify(&directory, &m).map_err(|e| e.to_string())?;
            println!(
                "{}",
                serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
            );
            Ok(if report.valid {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            })
        }
    }
}
fn main() {
    match run() {
        Ok(code) => std::process::exit(if code == ExitCode::SUCCESS { 0 } else { 1 }),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2)
        }
    }
}
