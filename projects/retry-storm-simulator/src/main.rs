use retry_storm_simulator::{simulate, Scenario};
use std::{env, fs, process};
fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let path = args
        .next()
        .ok_or("usage: retry-storm-simulator <scenario.json> [--compare]")?;
    let compare = args.any(|arg| arg == "--compare");
    let input = fs::read_to_string(path).map_err(|e| e.to_string())?;
    let scenario: Scenario = serde_json::from_str(&input).map_err(|e| e.to_string())?;
    let report = simulate(&scenario)?;
    if compare {
        let mut baseline = scenario.clone();
        for dependency in &mut baseline.dependencies {
            dependency.policy.max_retries = 0;
        }
        let other = simulate(&baseline)?;
        println!(
            "comparison: configured_events={} retry_disabled_events={}",
            report.events_processed, other.events_processed
        );
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
    );
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}
