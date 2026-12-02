use clap::Parser;
use inference_prefix_coalescer::scheduler::{replay, Config, TimedRequest};
use serde::Deserialize;
use std::{fs, path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(about = "Replay deterministic prefix-conditioned inference coalescing")]
struct Args {
    #[arg(long)]
    input: PathBuf,
    #[arg(long, default_value_t = 10)]
    max_wait_ms: u64,
    #[arg(long, default_value_t = 8)]
    max_batch_size: usize,
    #[arg(long, default_value_t = 2)]
    min_shared_prefix_tokens: usize,
}
#[derive(Deserialize)]
struct Workload {
    requests: Vec<TimedRequest>,
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let workload: Workload = serde_json::from_slice(&fs::read(args.input)?)?;
    let result = replay(
        workload.requests,
        &Config {
            max_wait_ms: args.max_wait_ms,
            max_batch_size: args.max_batch_size,
            min_shared_prefix_tokens: args.min_shared_prefix_tokens,
        },
    );
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
