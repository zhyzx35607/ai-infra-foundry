use clap::{Parser, ValueEnum};
use model_weight_shard_planner::{parse_inventory, plan, write_json, Strategy};
use std::{
    fs::File,
    io::{self, BufReader},
};

#[derive(Parser)]
#[command(
    about = "Plan deterministic model weight storage shards from versioned JSONL inventories"
)]
struct Cli {
    #[arg(short, long)]
    input: Option<String>,
    #[arg(short, long)]
    output: Option<String>,
    #[arg(long)]
    shard_limit: u64,
    #[arg(long, value_enum, default_value_t=StrategyArg::Sequential)]
    strategy: StrategyArg,
    #[arg(long, default_value_t = 32)]
    index_entry_bytes: u64,
}
#[derive(Clone, Copy, ValueEnum)]
enum StrategyArg {
    Sequential,
    Balanced,
}
impl From<StrategyArg> for Strategy {
    fn from(value: StrategyArg) -> Self {
        match value {
            StrategyArg::Sequential => Self::Sequential,
            StrategyArg::Balanced => Self::Balanced,
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let reader: Box<dyn io::BufRead> = match cli.input {
        Some(p) => Box::new(BufReader::new(File::open(p)?)),
        None => Box::new(BufReader::new(io::stdin())),
    };
    let (header, tensors) = parse_inventory(reader)?;
    let manifest = plan(
        &tensors,
        header.alignment_bytes,
        cli.shard_limit,
        cli.strategy.into(),
        cli.index_entry_bytes,
    )?;
    match cli.output {
        Some(p) => write_json(&manifest, File::create(p)?)?,
        None => write_json(&manifest, io::stdout().lock())?,
    }
    if !manifest.diagnostics.oversized_tensors.is_empty() {
        std::process::exit(2);
    }
    Ok(())
}
