use deterministic_chaos_scenarios::{generate, Scenario};
use std::{env, fs, io::{self, Read}};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("generate") => {
            let seed = args.get(2).ok_or("generate requires a seed")?.parse()?;
            let operations = args.get(3).map_or(Ok(20), |value| value.parse())?;
            let max_events = args.get(4).map_or(Ok(1000), |value| value.parse())?;
            print!("{}", generate(seed, operations, max_events).to_jsonl()?);
        }
        Some("replay") => {
            let input = if let Some(path) = args.get(2) { fs::read_to_string(path)? } else {
                let mut input = String::new(); io::stdin().read_to_string(&mut input)?; input
            };
            let scenario = Scenario::from_jsonl(&input)?;
            let replay = scenario.replay()?;
            print!("{}", replay.to_jsonl()?);
            eprintln!("metrics {}", serde_json::to_string(&replay.metrics)?);
        }
        _ => return Err("usage: chaos-scenarios generate <seed> [operations] [max-events] | replay [scenario.jsonl]".into()),
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() { eprintln!("chaos-scenarios: {error}"); std::process::exit(2); }
}
