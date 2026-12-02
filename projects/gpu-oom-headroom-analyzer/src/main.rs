use gpu_oom_headroom_analyzer::{estimate, scenario, InputConfig};
use std::collections::BTreeMap;
use std::{env, fs, process};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let path = env::args()
        .nth(1)
        .ok_or("usage: gpu-oom-headroom-analyzer <workload.json>")?;
    let input: InputConfig = serde_json::from_str(&fs::read_to_string(path)?)?;
    input.validate().map_err(|errors| errors.join("; "))?;

    let default_concurrency = input
        .workloads
        .iter()
        .map(|workload| (workload.id.clone(), workload.concurrency as usize))
        .collect::<BTreeMap<_, _>>();
    let report = estimate(&input, &default_concurrency)?;
    let scenarios = scenario::analyze(&input, 10_000)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "estimate": report,
            "scenario_analysis": scenarios,
        }))?
    );
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}
