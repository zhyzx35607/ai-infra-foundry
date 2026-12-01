use clap::{Parser, Subcommand};
use lora_composition_planner::{analyze, plan, Manifest};
use std::{fs, path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(about = "Offline compatibility analysis and merge planning for LoRA manifests")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Validate {
        manifest: PathBuf,
    },
    Analyze {
        left: PathBuf,
        right: PathBuf,
    },
    Plan {
        manifests: Vec<PathBuf>,
        #[arg(long, default_value_t = 2)]
        bytes_per_parameter: u64,
    },
}
fn read(path: &PathBuf) -> Result<Manifest, String> {
    let s = fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let m: Manifest = serde_json::from_str(&s).map_err(|e| format!("{}: {e}", path.display()))?;
    m.validate()?;
    Ok(m)
}
fn run() -> Result<(), String> {
    match Cli::parse().command {
        Command::Validate { manifest } => {
            let m = read(&manifest)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&m).map_err(|e| e.to_string())?
            );
        }
        Command::Analyze { left, right } => {
            let a = read(&left)?;
            let b = read(&right)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&analyze(&a, &b)).map_err(|e| e.to_string())?
            );
        }
        Command::Plan {
            manifests,
            bytes_per_parameter,
        } => {
            let ms = manifests.iter().map(read).collect::<Result<Vec<_>, _>>()?;
            let p = plan(&ms, bytes_per_parameter)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&p).map_err(|e| e.to_string())?
            );
        }
    }
    Ok(())
}
fn main() -> ExitCode {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
