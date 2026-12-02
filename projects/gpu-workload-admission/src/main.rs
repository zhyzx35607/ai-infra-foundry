use clap::Parser;
use gpu_workload_admission::{plan, Scenario, Strategy};
use std::{fs, path::PathBuf};
#[derive(Parser)]
struct Args {
    #[arg(long)]
    scenario: PathBuf,
    #[arg(long, default_value = "compare")]
    strategy: String,
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a = Args::parse();
    let s: Scenario = serde_json::from_slice(&fs::read(a.scenario)?)?;
    let out = match a.strategy.as_str() {
        "priority_first" => vec![plan(&s, Strategy::PriorityFirst)?],
        "cost_aware" => vec![plan(&s, Strategy::CostAware)?],
        "compare" => vec![
            plan(&s, Strategy::PriorityFirst)?,
            plan(&s, Strategy::CostAware)?,
        ],
        _ => return Err("strategy must be priority_first, cost_aware, or compare".into()),
    };
    println!("{}", serde_json::to_string_pretty(&out)?);
    Ok(())
}
