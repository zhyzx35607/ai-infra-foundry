use clap::Parser;
use inference_queueing_model::{simulate, Scenario};
use std::fs;

#[derive(Parser)]
#[command(about = "Deterministic seeded inference queue workload simulator")]
struct Args {
    /// JSON scenario file or JSON array of scenarios.
    #[arg(long)]
    config: String,
    /// Sweep worker counts inclusively, replacing each scenario's workers.
    #[arg(long)]
    workers: Option<String>,
    #[arg(long)]
    output: Option<String>,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let input = fs::read_to_string(args.config)?;
    let scenarios: Vec<Scenario> = match serde_json::from_str::<Vec<Scenario>>(&input) {
        Ok(items) => items,
        Err(_) => vec![serde_json::from_str(&input)?],
    };
    let worker_range = args.workers.map(|value| parse_range(&value)).transpose()?;
    let mut reports = Vec::new();
    for (scenario_index, scenario) in scenarios.into_iter().enumerate() {
        let workers: Vec<usize> = if let Some((start, end)) = worker_range { (start..=end).collect() } else { vec![scenario.workers] };
        for count in workers {
            let mut candidate = scenario.clone();
            candidate.workers = count;
            reports.push(serde_json::json!({ "scenario_index": scenario_index, "scenario": candidate, "metrics": simulate(&candidate)? }));
        }
    }
    let report = serde_json::to_string_pretty(&reports)?;
    if let Some(path) = args.output { fs::write(path, report)?; } else { println!("{report}"); }
    Ok(())
}

fn parse_range(value: &str) -> Result<(usize, usize), String> {
    let (start, end) = value.split_once('-').ok_or("worker range must be START-END")?;
    let start: usize = start.parse().map_err(|_| "invalid worker range start")?;
    let end: usize = end.parse().map_err(|_| "invalid worker range end")?;
    if start == 0 || end < start { return Err("worker range must be positive and ordered".into()); }
    Ok((start, end))
}
