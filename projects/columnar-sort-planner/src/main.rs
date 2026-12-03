use columnar_sort_planner::{Input, Plan, SweepInput};
use serde::Deserialize;
use std::io::{self, Read};

#[derive(Deserialize)]
#[serde(untagged)]
enum Request { Single(Input), Sweep(SweepInput) }

#[derive(serde::Serialize)]
struct SweepReport { mode: &'static str, cases: Vec<Plan> }

fn run() -> Result<(), String> {
    let mut text = String::new();
    io::stdin().read_to_string(&mut text).map_err(|error| error.to_string())?;
    let request: Request = serde_json::from_str(&text).map_err(|error| error.to_string())?;
    let output = match request {
        Request::Single(input) => serde_json::to_value(input.plan()?).map_err(|error| error.to_string())?,
        Request::Sweep(sweep) => serde_json::to_value(SweepReport { mode: "sweep", cases: sweep.plans()? }).map_err(|error| error.to_string())?,
    };
    serde_json::to_writer_pretty(io::stdout().lock(), &output).map_err(|error| error.to_string())?;
    println!();
    Ok(())
}

fn main() {
    if let Err(error) = run() { eprintln!("columnar-sort-planner: {error}"); std::process::exit(2); }
}
