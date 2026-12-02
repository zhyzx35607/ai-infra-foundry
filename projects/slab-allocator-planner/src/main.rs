use slab_allocator_planner::{simulate, Config, Trace};
use std::{env, fs, process};

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 {
        return Err("usage: slab-allocator-planner <trace.json> [config.json] | --generate <seed> <allocations> <max-size> <lifetime>".into());
    }
    if args[1] == "--generate" {
        if args.len() != 6 {
            return Err("--generate requires seed, allocations, max-size, lifetime".into());
        }
        let trace = Trace::synthetic(
            args[2].parse().map_err(|_| "invalid seed")?,
            args[3].parse().map_err(|_| "invalid allocation count")?,
            args[4].parse().map_err(|_| "invalid max size")?,
            args[5].parse().map_err(|_| "invalid lifetime")?,
        )?;
        println!(
            "{}",
            serde_json::to_string_pretty(&trace).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    if args.len() > 3 {
        return Err("too many arguments".into());
    }
    let trace =
        Trace::parse(&fs::read_to_string(&args[1]).map_err(|e| format!("read trace: {e}"))?)?;
    let config = if let Some(path) = args.get(2) {
        serde_json::from_str::<Config>(
            &fs::read_to_string(path).map_err(|e| format!("read config: {e}"))?,
        )
        .map_err(|e| format!("invalid config: {e}"))?
    } else {
        serde_json::from_str("{}").unwrap()
    };
    let report = simulate(&trace, &config)?;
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
