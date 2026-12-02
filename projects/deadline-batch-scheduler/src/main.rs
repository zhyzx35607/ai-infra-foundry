use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use deadline_batch_scheduler::{
    compare, parse_workload, serialize_report, synthetic_burst, validate_workload, MAX_INPUT_BYTES,
};
use std::{
    fs,
    io::{self, Read},
    path::PathBuf,
};

#[derive(Parser)]
#[command(about = "Compare deadline-aware inference batching policies")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Compare {
        #[arg(long)]
        input: Option<PathBuf>,
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[arg(long, default_value_t = 1000)]
        count: usize,
        #[arg(long, default_value_t = 10)]
        bursts: usize,
        #[arg(long, default_value_t = 8)]
        max_batch_size: usize,
        #[arg(long, default_value_t = 5)]
        max_wait: u64,
    },
    Generate {
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[arg(long, default_value_t = 1000)]
        count: usize,
        #[arg(long, default_value_t = 10)]
        bursts: usize,
    },
}

fn read_input(path: Option<PathBuf>) -> Result<String> {
    let mut input = String::new();
    match path {
        Some(path) => {
            let metadata =
                fs::metadata(&path).with_context(|| format!("inspect {}", path.display()))?;
            anyhow::ensure!(
                metadata.len() as usize <= MAX_INPUT_BYTES,
                "input exceeds {MAX_INPUT_BYTES} bytes"
            );
            input =
                fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
        }
        None => {
            io::stdin()
                .take((MAX_INPUT_BYTES + 1) as u64)
                .read_to_string(&mut input)?;
            anyhow::ensure!(
                input.len() <= MAX_INPUT_BYTES,
                "input exceeds {MAX_INPUT_BYTES} bytes"
            );
        }
    }
    Ok(input)
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Compare {
            input,
            seed,
            count,
            bursts,
            max_batch_size,
            max_wait,
        } => {
            let workload = if input.is_some() {
                parse_workload(&read_input(input)?)?
            } else {
                synthetic_burst(seed, count, bursts)?
            };
            let reports = compare(&workload, max_batch_size, max_wait)?;
            println!("{}", serialize_report(&reports)?);
        }
        Command::Generate {
            seed,
            count,
            bursts,
        } => {
            let workload = synthetic_burst(seed, count, bursts)?;
            validate_workload(&workload)?;
            println!("{}", serde_json::to_string_pretty(&workload)?);
        }
    }
    Ok(())
}
