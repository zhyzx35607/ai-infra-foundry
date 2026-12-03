use clap::Parser;
use serde::Serialize;
use std::fs;
use wal_group_commit_planner::{simulate, Config};

#[derive(Parser)]
#[command(about = "Deterministic WAL group-commit workload planner")]
struct Args {
    #[arg(long)]
    config: String,
    #[arg(long, default_value_t = 1)]
    batch_from: usize,
    #[arg(long, default_value_t = 16)]
    batch_to: usize,
    #[arg(long, default_value_t = 0.0)]
    delay_from_ms: f64,
    #[arg(long, default_value_t = 5.0)]
    delay_to_ms: f64,
    #[arg(long, default_value_t = 1.0)]
    delay_step_ms: f64,
    #[arg(long)]
    output: Option<String>,
}

#[derive(Serialize)]
struct ResultRow {
    config: Config,
    metrics: wal_group_commit_planner::Metrics,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    if args.batch_from == 0
        || args.batch_to < args.batch_from
        || !args.delay_step_ms.is_finite()
        || args.delay_step_ms <= 0.0
        || args.delay_to_ms < args.delay_from_ms
    {
        return Err("invalid sweep range".into());
    }
    let template: Config = serde_json::from_str(&fs::read_to_string(args.config)?)?;
    let mut rows = Vec::new();
    for batch in args.batch_from..=args.batch_to {
        let mut delay = args.delay_from_ms;
        while delay <= args.delay_to_ms + f64::EPSILON {
            let mut config = template.clone();
            config.max_batch_size = batch;
            config.batching_delay_ms = delay;
            rows.push(ResultRow {
                metrics: simulate(&config)?,
                config,
            });
            delay += args.delay_step_ms;
        }
    }
    let json = serde_json::to_string_pretty(&rows)?;
    if let Some(path) = args.output {
        fs::write(path, json)?;
    } else {
        println!("{json}");
    }
    Ok(())
}
