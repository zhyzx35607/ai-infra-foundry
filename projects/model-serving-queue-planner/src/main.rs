use clap::Parser;
use model_serving_queue_planner::{simulate, Config};
use std::fs;

#[derive(Parser)]
struct Args {
    #[arg(long)]
    config: String,
    #[arg(long, default_value_t = 1)]
    concurrency: usize,
    #[arg(long, default_value_t = 1)]
    concurrency_to: usize,
    #[arg(long, default_value_t = 1)]
    batch: usize,
    #[arg(long, default_value_t = 1)]
    batch_to: usize,
    #[arg(long)]
    output: Option<String>,
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let template: Config = serde_json::from_str(&fs::read_to_string(args.config)?)?;
    let mut results = Vec::new();
    for concurrency in args.concurrency..=args.concurrency_to {
        for batch in args.batch..=args.batch_to {
            let mut c = template.clone();
            c.concurrency = concurrency;
            c.batching.max_batch_size = batch;
            results.push(serde_json::json!({"config":c,"metrics":simulate(&c)?}));
        }
    }
    let text = serde_json::to_string_pretty(&results)?;
    if let Some(path) = args.output {
        fs::write(path, text)?;
    } else {
        println!("{text}");
    }
    Ok(())
}
