use gpu_launch_break_even::{analyze, benchmark, generate, Config, Scenario};
use std::{
    env, fs,
    io::{self, Write},
};
fn usage() -> &'static str {
    "usage: gpu-launch-break-even analyze <scenario.json> [config.json] | generate <seed> <graphs> <ops> [output|-] | bench <seed> <graphs> <ops>"
}
fn num<T: std::str::FromStr>(
    s: Option<&String>,
    what: &str,
) -> Result<T, Box<dyn std::error::Error>> {
    Ok(s.ok_or(what)?
        .parse()
        .map_err(|_| format!("invalid {what}"))?)
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("analyze") => {
            let path = args.get(2).ok_or(usage())?;
            let scenario: Scenario = serde_json::from_slice(&fs::read(path)?)?;
            let config = if let Some(p) = args.get(3) {
                serde_json::from_slice(&fs::read(p)?)?
            } else {
                Config::default()
            };
            println!(
                "{}",
                serde_json::to_string_pretty(&analyze(&scenario, &config)?)?
            );
        }
        Some("generate") => {
            let scenario = generate(
                num(args.get(2), "seed")?,
                num(args.get(3), "graph count")?,
                num(args.get(4), "ops per graph")?,
            );
            let bytes = serde_json::to_vec_pretty(&scenario)?;
            if let Some(path) = args.get(5).filter(|p| p.as_str() != "-") {
                fs::write(path, bytes)?;
            } else {
                io::stdout().write_all(&bytes)?;
            }
        }
        Some("bench") => {
            let (operations, seconds) = benchmark(
                num(args.get(2), "seed")?,
                num(args.get(3), "graph count")?,
                num(args.get(4), "ops per graph")?,
            );
            let throughput = if seconds == 0.0 {
                f64::INFINITY
            } else {
                operations as f64 / seconds
            };
            println!(
                "{}",
                serde_json::json!({"operations": operations, "elapsed_seconds": seconds, "planner_ops_per_second": throughput})
            );
        }
        _ => return Err(usage().into()),
    }
    Ok(())
}
