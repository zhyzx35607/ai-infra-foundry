use clap::{Parser, Subcommand};
use kv_cache_evictor::{parse_jsonl, simulate, synthetic_trace, Policy};
use std::{
    fs,
    io::{self, Read, Write},
    path::PathBuf,
};

#[derive(Parser)]
#[command(about = "Deterministic workload-aware KV cache eviction simulator")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Replay {
        #[arg(short, long)]
        input: Option<PathBuf>,
        #[arg(long, default_value = "both")]
        policy: String,
    },
    Generate {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 32)]
        count: usize,
        #[arg(long, default_value_t = 16)]
        capacity: u64,
    },
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Generate {
            seed,
            count,
            capacity,
        } => {
            let trace = synthetic_trace(seed, count, capacity);
            let mut out = io::stdout().lock();
            writeln!(
                out,
                "{}",
                serde_json::json!({"type":"header","capacity":trace.capacity})
            )?;
            for event in trace.events {
                writeln!(out, "{}", serde_json::to_string(&event)?)?;
            }
        }
        Command::Replay { input, policy } => {
            let content = if let Some(path) = input {
                fs::read_to_string(path)?
            } else {
                let mut s = String::new();
                io::stdin().read_to_string(&mut s)?;
                s
            };
            let trace = parse_jsonl(&content)?;
            let policies: Vec<Policy> = match policy.as_str() {
                "lru" => vec![Policy::Lru],
                "cost-aware" => vec![Policy::CostAware],
                "both" => vec![Policy::Lru, Policy::CostAware],
                _ => return Err("policy must be lru, cost-aware, or both".into()),
            };
            let mut out = io::stdout().lock();
            for p in policies {
                writeln!(out, "{}", serde_json::to_string(&simulate(&trace, p)?)?)?;
            }
        }
    }
    Ok(())
}
