use clap::Parser;
use inference_batch_scheduler::{batching, simulate, Policy, Workload};
use std::fs;
use std::io::{self, BufRead};

#[derive(Parser)]
#[command(about = "Replay a deterministic inference workload under multiple batching policies")]
struct Args {
    /// Input JSON file. Use - for stdin.
    #[arg(short, long, conflicts_with = "config")]
    input: Option<String>,
    /// Generated workload and hardware JSON configuration for three-policy comparison.
    #[arg(long, conflicts_with = "input")]
    config: Option<String>,
    /// Generate and print a seeded JSON request trace from a comparison config.
    #[arg(long, conflicts_with_all = ["input", "config"])]
    generate: Option<String>,
    /// Comma-separated policies: fifo,shortest_work,deadline_aware
    #[arg(long, default_value = "fifo,shortest_work,deadline_aware")]
    policies: String,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    if let Some(path) = args.generate {
        let config: batching::ComparisonConfig = serde_json::from_str(&fs::read_to_string(path)?)?;
        let requests = batching::generate_workload(&config.workload).map_err(io::Error::other)?;
        println!("{}", serde_json::to_string_pretty(&serde_json::json!({
            "seed": config.workload.seed,
            "requests": requests
        }))?);
        return Ok(());
    }
    if let Some(path) = args.config {
        let config: batching::ComparisonConfig = serde_json::from_str(&fs::read_to_string(path)?)?;
        let reports = batching::compare(&config).map_err(io::Error::other)?;
        println!("{}", serde_json::to_string_pretty(&reports)?);
        return Ok(());
    }
    let input = args.input.unwrap_or_else(|| "-".into());
    let source = if input == "-" {
        io::stdin()
            .lock()
            .lines()
            .collect::<Result<Vec<_>, _>>()?
            .join("\n")
    } else {
        fs::read_to_string(input)?
    };
    let workload: Workload = serde_json::from_str(&source)?;
    workload.validate().map_err(io::Error::other)?;
    for name in args.policies.split(',') {
        let policy = match name.trim() {
            "fifo" => Policy::Fifo,
            "shortest_work" => Policy::ShortestWork,
            "deadline_aware" => Policy::DeadlineAware,
            other => return Err(format!("unknown policy {other}").into()),
        };
        let summary = simulate(&workload, policy).map_err(io::Error::other)?;
        println!("{}", serde_json::to_string(&summary)?);
    }
    Ok(())
}
