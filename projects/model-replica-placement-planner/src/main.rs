use clap::Parser;
use model_replica_placement_planner::{plan, Input};
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;

#[derive(Debug, Parser)]
#[command(about = "Plan deterministic, topology-aware model replica placements")]
struct Args {
    /// JSON input document describing a model and accelerator topology.
    #[arg(long)]
    config: PathBuf,
    /// Write the JSON report to this file instead of standard output.
    #[arg(long)]
    output: Option<PathBuf>,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("model-replica-placement-planner: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let contents = fs::read_to_string(&args.config)?;
    let input: Input = serde_json::from_str(&contents)?;
    let report = plan(&input).map_err(io::Error::other)?;
    let encoded = serde_json::to_string_pretty(&report)?;
    if let Some(path) = args.output {
        fs::write(path, encoded)?;
    } else {
        let mut stdout = io::stdout().lock();
        writeln!(stdout, "{encoded}")?;
    }
    Ok(())
}
