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
    if args.len() < 2 || args[0] != "explore" {
        return Err(
            "usage: consensus-state-explorer explore MODEL.json [--max-states N] [--max-depth N]"
                .into(),
        );
    }
    let model: Model = serde_json::from_str(&fs::read_to_string(&args[1])?)?;
    let bounds = Bounds {
        max_states: option(&args, "--max-states", 100_000)?,
        max_depth: option(&args, "--max-depth", 30)?,
    };
    let report = model.explore(bounds)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
fn option<T: std::str::FromStr>(
    args: &[String],
    key: &str,
    default: T,
) -> Result<T, Box<dyn std::error::Error>>
where
    T::Err: std::error::Error + 'static,
{
    match args.iter().position(|arg| arg == key) {
        Some(i) => Ok(args.get(i + 1).ok_or("missing option value")?.parse()?),
        None => Ok(default),
    }
}
