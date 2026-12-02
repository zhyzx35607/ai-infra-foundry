use gpu_memory_pool_replay::{replay, synthetic, Policy, Trace};
use std::{env, fs, process};

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("--generate") {
        if args.len() != 6 {
            return Err("usage: --generate SEED ALLOCS MAX_SIZE LIFETIME CAPACITY".into());
        }
        let trace = synthetic(
            args[1].parse().map_err(|_| "invalid seed")?,
            args[2].parse().map_err(|_| "invalid count")?,
            args[3].parse().map_err(|_| "invalid max size")?,
            args[4].parse().map_err(|_| "invalid lifetime")?,
            args[5].parse().map_err(|_| "invalid capacity")?,
        )?;
        println!(
            "{}",
            serde_json::to_string_pretty(&trace).map_err(|e| e.to_string())?
        );
        return Ok(());
    }
    if args.len() != 1 {
        return Err("usage: gpu-memory-pool-replay TRACE.json".into());
    }
    let text = fs::read_to_string(&args[0]).map_err(|e| e.to_string())?;
    let trace = Trace::parse(&text)?;
    let reports: Result<Vec<_>, String> = [Policy::FirstFit, Policy::BestFit, Policy::SizeClass]
        .into_iter()
        .map(|p| replay(&trace, p, true))
        .collect();
    println!(
        "{}",
        serde_json::to_string_pretty(&reports?).map_err(|e| e.to_string())?
    );
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}
