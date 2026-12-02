use parquet_scan_planner::{plan, synthetic_sweep, Predicate, RowGroup};
use serde::Deserialize;
use std::io::{self, Read};

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
enum Request {
    Plan { row_groups: Vec<RowGroup>, predicate: Predicate },
    Sweep { seed: u64, groups: usize },
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = String::new();
    io::stdin().read_to_string(&mut input)?;
    let request: Request = serde_json::from_str(&input)?;
    let output = match request {
        Request::Plan { row_groups, predicate } => serde_json::to_value(plan(&row_groups, &predicate))?,
        Request::Sweep { seed, groups } => serde_json::to_value(synthetic_sweep(seed, groups))?,
    };
    println!("{}", serde_json::to_string_pretty(&output)?);
    Ok(())
}
