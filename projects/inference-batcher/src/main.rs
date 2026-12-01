use clap::{Parser, ValueEnum};
use inference_batcher::{seeded_trace, simulate, Config, Policy, Request};
use std::fs::File;
use std::io::{BufRead, BufReader};

#[derive(Clone, Copy, ValueEnum)]
enum PolicyArg {
    Fifo,
    LengthBucketed,
}
#[derive(Parser)]
#[command(about = "Discrete-event inference request batching simulator")]
struct Args {
    #[arg(long)]
    trace: Option<String>,
    #[arg(long, value_enum, default_value = "fifo")]
    policy: PolicyArg,
    #[arg(long, default_value_t = 4096)]
    max_tokens: u64,
    #[arg(long, default_value_t = 16)]
    max_items: usize,
    #[arg(long, default_value_t = 5)]
    max_wait: u64,
    #[arg(long, default_value_t = 512)]
    service_tokens_per_tick: u64,
    #[arg(long)]
    benchmark: bool,
    #[arg(long, default_value_t = 42)]
    seed: u64,
    #[arg(long, default_value_t = 1000)]
    count: usize,
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let requests = if args.benchmark {
        seeded_trace(args.seed, args.count)
    } else {
        let path = args
            .trace
            .as_deref()
            .ok_or("provide --trace or use --benchmark")?;
        let reader = BufReader::new(File::open(path)?);
        reader
            .lines()
            .enumerate()
            .filter_map(|(line_no, line)| match line {
                Ok(line) if line.trim().is_empty() => None,
                Ok(line) => Some(serde_json::from_str::<Request>(&line).map_err(
                    |e| -> Box<dyn std::error::Error> {
                        format!("line {}: {e}", line_no + 1).into()
                    },
                )),
                Err(e) => Some(Err(Box::new(e) as Box<dyn std::error::Error>)),
            })
            .collect::<Result<Vec<_>, Box<dyn std::error::Error>>>()?
    };
    let config = Config {
        max_tokens: args.max_tokens,
        max_items: args.max_items,
        max_wait: args.max_wait,
        service_tokens_per_tick: args.service_tokens_per_tick,
        policy: match args.policy {
            PolicyArg::Fifo => Policy::Fifo,
            PolicyArg::LengthBucketed => Policy::LengthBucketed,
        },
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&simulate(&requests, &config)?)?
    );
    Ok(())
}
