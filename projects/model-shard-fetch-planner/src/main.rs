use clap::{Parser, Subcommand};
use model_shard_fetch_planner::{parse_manifest, plan, reconcile, PlannerState};
use std::{
    fs,
    io::{self, Read},
    path::PathBuf,
};

#[derive(Parser)]
#[command(
    name = "model-shard-fetch-planner",
    about = "Validate and plan provider-independent model shard fetches"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Validate {
        manifest: PathBuf,
    },
    Reconcile {
        manifest: PathBuf,
        #[arg(long)]
        root: PathBuf,
    },
    Plan {
        manifest: PathBuf,
        #[arg(long)]
        root: PathBuf,
        #[arg(long)]
        budget_bytes: u64,
        #[arg(long, default_value_t = 4)]
        concurrency: usize,
        #[arg(long)]
        state: Option<PathBuf>,
        #[arg(long)]
        state_out: Option<PathBuf>,
    },
}

fn main() {
    if let Err(error) = run() {
        eprintln!("model-shard-fetch-planner: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let cli = Cli::parse();
    let manifest_path = match &cli.command {
        Command::Validate { manifest }
        | Command::Reconcile { manifest, .. }
        | Command::Plan { manifest, .. } => manifest,
    };
    let bytes = if manifest_path.as_os_str() == "-" {
        let mut bytes = Vec::new();
        io::stdin()
            .take(1_048_577)
            .read_to_end(&mut bytes)
            .map_err(|e| e.to_string())?;
        bytes
    } else {
        fs::read(manifest_path)
            .map_err(|e| format!("cannot read manifest {}: {e}", manifest_path.display()))?
    };
    let manifest = parse_manifest(&bytes).map_err(|e| e.to_string())?;
    match cli.command {
        Command::Validate { .. } => println!(
            "valid version {} manifest with {} shards",
            manifest.version,
            manifest.shards.len()
        ),
        Command::Reconcile { root, .. } => {
            print_json(&reconcile(&manifest, &root).map_err(|e| e.to_string())?)?
        }
        Command::Plan {
            root,
            budget_bytes,
            concurrency,
            state,
            state_out,
            ..
        } => {
            let inventory = reconcile(&manifest, &root).map_err(|e| e.to_string())?;
            let state = match state {
                Some(path) => serde_json::from_slice(
                    &fs::read(&path)
                        .map_err(|e| format!("cannot read state {}: {e}", path.display()))?,
                )
                .map_err(|e| format!("invalid plan state: {e}"))?,
                None => PlannerState::default(),
            };
            let fetch_plan = plan(&manifest, &inventory, budget_bytes, concurrency, state)
                .map_err(|e| e.to_string())?;
            if let Some(path) = state_out {
                let bytes =
                    serde_json::to_vec_pretty(&fetch_plan.state).map_err(|e| e.to_string())?;
                fs::write(&path, bytes)
                    .map_err(|e| format!("cannot write state {}: {e}", path.display()))?;
            }
            print_json(&fetch_plan)?;
        }
    }
    Ok(())
}

fn print_json(value: &impl serde::Serialize) -> Result<(), String> {
    serde_json::to_writer_pretty(io::stdout().lock(), value).map_err(|e| e.to_string())?;
    println!();
    Ok(())
}
