use model_serving_router::{route, Scenario};
use std::{env, fs, io::{self, Read}, process};

const MAX_INPUT_BYTES: usize = 8 * 1024 * 1024;

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let input = if let Some(path) = args.next() {
        if args.next().is_some() { return Err("usage: model-serving-router [scenario.json]".into()); }
        fs::read(path)?
    } else {
        let mut bytes = Vec::new();
        io::stdin().take((MAX_INPUT_BYTES + 1) as u64).read_to_end(&mut bytes)?;
        bytes
    };
    if input.len() > MAX_INPUT_BYTES { return Err("scenario exceeds 8 MiB input limit".into()); }
    let scenario: Scenario = serde_json::from_slice(&input)?;
    let decision = route(&scenario)?;
    println!("{}", serde_json::to_string(&decision)?);
    Ok(())
}

fn main() { if let Err(error) = run() { eprintln!("error: {error}"); process::exit(2); } }
