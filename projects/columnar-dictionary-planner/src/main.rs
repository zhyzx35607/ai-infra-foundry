use columnar_dictionary_planner::{analyze_workload, ColumnStats, CostConfig};
use serde::Deserialize;
use std::{
    env,
    io::{self, Read},
    process,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    #[serde(default)]
    config: CostConfig,
    columns: Vec<ColumnStats>,
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    if args.len() > 2 || args.get(1).is_some_and(|a| a != "--pretty") {
        return Err("usage: columnar-planner [--pretty] < workload.json".into());
    }
    let mut raw = String::new();
    io::stdin()
        .take(16 * 1024 * 1024 + 1)
        .read_to_string(&mut raw)
        .map_err(|e| e.to_string())?;
    if raw.len() > 16 * 1024 * 1024 {
        return Err("input exceeds 16 MiB limit".into());
    }
    let input: Input = serde_json::from_str(&raw).map_err(|e| format!("invalid input: {e}"))?;
    if input.columns.is_empty() || input.columns.len() > 10_000 {
        return Err("columns must contain 1..=10000 entries".into());
    }
    let analyses = analyze_workload(&input.columns, input.config)?;
    let result = serde_json::json!({"columns": analyses, "recommendations": analyses.iter().map(|a| (&a.name, &a.recommendation)).collect::<std::collections::BTreeMap<_,_>>()});
    let output = if args.get(1).is_some() {
        serde_json::to_string_pretty(&result)
    } else {
        serde_json::to_string(&result)
    }
    .map_err(|e| e.to_string())?;
    println!("{output}");
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        process::exit(2);
    }
}
