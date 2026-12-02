use gpu_transfer_planner::{plan, Scenario, SearchConfig};
use std::{env, fs};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.get(1).map(String::as_str) != Some("analyze") || args.len() < 3 || args.len() > 4 {
        return Err("usage: gpu-transfer-planner analyze <scenario.json> [search.json]".into());
    }
    let scenario: Scenario = serde_json::from_slice(&fs::read(&args[2])?)?;
    let config = if let Some(path) = args.get(3) {
        serde_json::from_slice(&fs::read(path)?)?
    } else {
        SearchConfig::default()
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&plan(&scenario, &config)?)?
    );
    Ok(())
}
