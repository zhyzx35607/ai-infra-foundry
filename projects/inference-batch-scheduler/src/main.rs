use clap::{Parser, Subcommand};
use inference_batch_scheduler::{parse_jsonl, seeded_workload, simulate, Input, Policy};
use std::{
    fs,
    io::{self, Write},
    path::PathBuf,
};

#[derive(Parser)]
#[command(about = "Replay and compare deadline-aware inference batching policies")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Generate {
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[arg(long, default_value_t = 100)]
        count: usize,
        #[arg(long, default_value_t = 30)]
        arrival_span: u64,
    },
    Replay {
        #[arg(short, long)]
        input: Option<PathBuf>,
        #[arg(long, default_value_t = 0)]
        seed: u64,
        #[arg(long, default_value_t = 100)]
        count: usize,
        #[arg(long, default_value_t = 30)]
        arrival_span: u64,
        #[arg(long, default_value_t = 4)]
        max_batch_size: usize,
        #[arg(long, default_value_t = 3)]
        max_wait: u64,
        #[arg(long, default_value_t = 10)]
        starvation_bound: u64,
        #[arg(long, default_value_t = 1)]
        service_time: u64,
    },
}

fn main() -> anyhow::Result<()> {
    let stdout = io::stdout();
    let mut out = stdout.lock();
    match Cli::parse().command {
        Command::Generate {
            seed,
            count,
            arrival_span,
        } => {
            for request in seeded_workload(seed, count, arrival_span) {
                writeln!(
                    out,
                    "{}",
                    serde_json::to_string(&Input::Request { request })?
                )?;
            }
        }
        Command::Replay {
            input,
            seed,
            count,
            arrival_span,
            max_batch_size,
            max_wait,
            starvation_bound,
            service_time,
        } => {
            let requests = if let Some(path) = input {
                parse_jsonl(&fs::read_to_string(path)?)?
            } else {
                seeded_workload(seed, count, arrival_span)
            };
            let policies = [
                Policy::immediate(max_batch_size),
                Policy {
                    name: "batching".into(),
                    max_wait,
                    max_batch_size,
                    starvation_bound,
                    service_time,
                },
            ];
            for policy in policies {
                let metrics = simulate(&requests, &policy)?;
                writeln!(
                    out,
                    "{}",
                    serde_json::json!({"policy": policy, "metrics": metrics})
                )?;
            }
        }
    }
    Ok(())
}
