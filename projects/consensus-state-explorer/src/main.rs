use consensus_state_explorer::{Bounds, Model};
use std::{env, fs};

fn main() {
    if let Err(error) = run() {
        eprintln!("consensus-state-explorer: {error}");
        std::process::exit(2);
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().map(String::as_str) != Some("explore") {
        return Err(usage().into());
    }
    let model_path = args.get(1).ok_or_else(usage)?;
    let mut max_states = 100_000;
    let mut max_depth = 30;
    let mut seen_states = false;
    let mut seen_depth = false;
    let mut index = 2;
    while index < args.len() {
        match args[index].as_str() {
            "--max-states" => {
                if seen_states {
                    return Err("duplicate option: --max-states".into());
                }
                seen_states = true;
                let value = match args.get(index + 1) {
                    Some(value) if !value.starts_with("--") => value,
                    _ => return Err("missing value for --max-states".into()),
                };
                max_states = value.parse()?;
            }
            "--max-depth" => {
                if seen_depth {
                    return Err("duplicate option: --max-depth".into());
                }
                seen_depth = true;
                let value = match args.get(index + 1) {
                    Some(value) if !value.starts_with("--") => value,
                    _ => return Err("missing value for --max-depth".into()),
                };
                max_depth = value.parse()?;
            }
            option => return Err(format!("unknown option or argument: {option}").into()),
        }
        index += 2;
    }

    let model: Model = serde_json::from_str(&fs::read_to_string(model_path)?)?;
    let bounds = Bounds {
        max_states,
        max_depth,
    };
    let report = model.explore(bounds)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn usage() -> &'static str {
    "usage: consensus-state-explorer explore MODEL.json [--max-states N] [--max-depth N]"
}
