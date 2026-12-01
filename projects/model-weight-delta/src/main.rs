use clap::Parser;
use model_weight_delta::{Options, compare, open_artifact};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "model-weight-delta",
    about = "Bounded-memory safetensors weight delta inspector"
)]
struct Cli {
    before: PathBuf,
    after: PathBuf,
    #[arg(long)]
    filter: Option<String>,
    #[arg(long, default_value_t = 64 * 1024 * 1024)]
    memory_limit_bytes: u64,
    #[arg(long, default_value_t = u64::MAX)]
    max_elements: u64,
    #[arg(long, default_value_t = 0.0)]
    abs_tolerance: f64,
    #[arg(long, default_value_t = 0.0)]
    rel_tolerance: f64,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let before = open_artifact(cli.before)?;
    let after = open_artifact(cli.after)?;
    let report = compare(
        &before,
        &after,
        &Options {
            memory_limit_bytes: cli.memory_limit_bytes,
            max_elements: cli.max_elements,
            filter: cli.filter,
            absolute_tolerance: cli.abs_tolerance,
            relative_tolerance: cli.rel_tolerance,
        },
    )?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
