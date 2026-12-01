use clap::{Parser, Subcommand};
use inference_scheduler::{parse_jsonl, run, synthetic_workload, Config, Input};
use std::{
    fs,
    io::{self, BufRead, Write},
    path::PathBuf,
};

#[derive(Parser)]
#[command(about = "Deterministic KV-budgeted inference scheduler")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Run {
        #[arg(short, long)]
        input: Option<PathBuf>,
        #[arg(long, default_value_t = 8192)]
        kv_capacity: u32,
        #[arg(long, default_value_t = 256)]
        queue_capacity: usize,
        #[arg(long, default_value_t = 2048)]
        prefill_token_budget: u32,
        #[arg(long, default_value_t = 64)]
        decode_token_budget: u32,
        #[arg(long, default_value_t = 32)]
        max_batch_size: usize,
    },
    Generate {
        #[arg(short, long, default_value_t = 32)]
        count: usize,
    },
}

fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Command::Generate { count } => {
            let stdout = io::stdout();
            let mut out = stdout.lock();
            for item in synthetic_workload(count) {
                writeln!(out, "{}", serde_json::to_string(&item)?)?;
            }
        }
        Command::Run {
            input,
            kv_capacity,
            queue_capacity,
            prefill_token_budget,
            decode_token_budget,
            max_batch_size,
        } => {
            let source = if let Some(path) = input {
                fs::read_to_string(path)?
            } else {
                let stdin = io::stdin();
                let mut text = String::new();
                for line in stdin.lock().lines() {
                    text.push_str(&line?);
                    text.push('\n');
                }
                text
            };
            let items: Vec<Input> = parse_jsonl(&source)?;
            let (decisions, summary) = run(
                items,
                Config {
                    kv_capacity,
                    queue_capacity,
                    prefill_token_budget,
                    decode_token_budget,
                    max_batch_size,
                    ..Config::default()
                },
            );
            let stdout = io::stdout();
            let mut out = stdout.lock();
            for decision in decisions {
                writeln!(out, "{}", serde_json::to_string(&decision)?)?;
            }
            writeln!(
                out,
                "{{\"type\":\"benchmark\",\"report\":{}}}",
                serde_json::to_string(&summary)?
            )?;
        }
    }
    Ok(())
}
