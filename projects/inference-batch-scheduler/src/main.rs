use clap::Parser;
use inference_batch_scheduler::{simulate, Policy, Workload};
use std::fs;
use std::io::{self, BufRead};

#[derive(Parser)]
#[command(about = "Replay a deterministic inference workload under multiple batching policies")]
struct Args {
    /// Input JSON file. Use - for stdin.
    #[arg(short, long)]
    input: String,
    /// Comma-separated policies: fifo,shortest_work,deadline_aware
    #[arg(long, default_value = "fifo,shortest_work,deadline_aware")]
    policies: String,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let source = if args.input == "-" {
        io::stdin()
            .lock()
            .lines()
            .collect::<Result<Vec<_>, _>>()?
            .join("\n")
    } else {
        fs::read_to_string(args.input)?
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
