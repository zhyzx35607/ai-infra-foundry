use event_time_join_engine::{Event, Joiner, Side, Window};
use serde::{Deserialize, Serialize};
use std::io::{self, BufRead};

#[derive(Deserialize)] #[serde(tag = "type", rename_all = "snake_case")]
enum Input { Event(Event), Watermark { side: Side, timestamp: u64 }, }
#[derive(Serialize)] struct Metrics { type_name: &'static str, retained: usize, high_water: usize }
fn main() { if let Err(e) = run() { eprintln!("event-time-join-engine: {e}"); std::process::exit(2); } }
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args().skip(1).collect::<Vec<_>>();
    let before = arg(&args, "--before", 100)?; let after = arg(&args, "--after", 100)?;
    let lateness = arg(&args, "--lateness", 0)?; let capacity = arg(&args, "--capacity", 10_000usize)?;
    let mut joiner = Joiner::new(Window { before, after }, lateness, capacity)?;
    let mut outputs = Vec::new();
    for (i, line) in io::stdin().lock().lines().enumerate() { let line = line?; if line.trim().is_empty() { continue; }
        let input: Input = serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", i + 1))?;
        match input { Input::Event(e) => outputs.extend(joiner.push(e)?), Input::Watermark { side, timestamp } => outputs.extend(joiner.advance(side, timestamp)?) }
    }
    for output in outputs { println!("{}", serde_json::to_string(&output)?); }
    println!("{}", serde_json::to_string(&Metrics { type_name: "metrics", retained: joiner.retained(), high_water: joiner.high_water() })?);
    Ok(())
}
fn arg<T: std::str::FromStr>(args: &[String], name: &str, default: T) -> Result<T, Box<dyn std::error::Error>> {
    Ok(match args.iter().position(|s| s == name) { Some(i) => args.get(i + 1).ok_or_else(|| format!("missing value for {name}"))?.parse().map_err(|_| format!("invalid value for {name}"))?, None => default })
}
