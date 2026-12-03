use serde::Deserialize;
use sql_cardinality_estimator::{estimate_plan, Catalog, LogicalPlan};
use std::{env, fs, process};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    statistics: Catalog,
    plan: LogicalPlan,
}

fn run() -> Result<(), String> {
    let path = env::args()
        .nth(1)
        .ok_or("usage: sql-cardinality-estimator INPUT.json (or - for stdin)")?;
    let raw = if path == "-" {
        use std::io::Read;
        let mut input = String::new();
        std::io::stdin()
            .read_to_string(&mut input)
            .map_err(|error| error.to_string())?;
        input
    } else {
        fs::read_to_string(&path).map_err(|error| format!("{path}: {error}"))?
    };
    let input: Input = serde_json::from_str(&raw).map_err(|error| error.to_string())?;
    let estimate = estimate_plan(&input.plan, &input.statistics)?;
    println!(
        "{}",
        serde_json::to_string(&estimate).map_err(|error| error.to_string())?
    );
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}
