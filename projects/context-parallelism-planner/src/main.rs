use context_parallelism_planner::{seeded_sweep, Config};
use std::{env, fs, process};

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 3 {
        return Err(
            "usage: context-parallelism-planner <estimate|sweep> <config.json> [seed] [samples]"
                .into(),
        );
    }
    let input =
        fs::read_to_string(&args[2]).map_err(|e| format!("cannot read {}: {e}", args[2]))?;
    let config = Config::parse(&input)?;
    let value = match args[1].as_str() {
        "estimate" => serde_json::to_value(config.estimate()?).map_err(|e| e.to_string())?,
        "sweep" => {
            let seed = args
                .get(3)
                .map(|x| x.parse::<u64>().map_err(|e| format!("invalid seed: {e}")))
                .transpose()?
                .unwrap_or(1);
            let samples = args
                .get(4)
                .map(|x| {
                    x.parse::<usize>()
                        .map_err(|e| format!("invalid sample count: {e}"))
                })
                .transpose()?
                .unwrap_or(16);
            serde_json::to_value(seeded_sweep(&config, seed, samples)?)
                .map_err(|e| e.to_string())?
        }
        _ => return Err("command must be estimate or sweep".into()),
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&value).map_err(|e| e.to_string())?
    );
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        process::exit(2);
    }
}
