use prefix_cache_locality_simulator::{capacity_sweep, read_trace, simulate, synthetic, Policy};
use serde_json::json;
use std::{
    env,
    fs::File,
    io::{self, BufReader},
    process,
};

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let cmd = args.next().unwrap_or_else(|| "--help".into());
    let mut count = 100usize;
    let mut seed = 42u64;
    let mut capacity = 64usize;
    let mut max_requests = 100_000usize;
    let mut path = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--count" => {
                count = args
                    .next()
                    .ok_or("--count requires value")?
                    .parse()
                    .map_err(|_| "invalid count")?
            }
            "--seed" => {
                seed = args
                    .next()
                    .ok_or("--seed requires value")?
                    .parse()
                    .map_err(|_| "invalid seed")?
            }
            "--capacity" => {
                capacity = args
                    .next()
                    .ok_or("--capacity requires value")?
                    .parse()
                    .map_err(|_| "invalid capacity")?
            }
            "--max-requests" => {
                max_requests = args
                    .next()
                    .ok_or("--max-requests requires value")?
                    .parse()
                    .map_err(|_| "invalid max-requests")?
            }
            "--help" | "-h" => {
                println!("Usage: prefix-cache-locality-simulator <simulate|synthetic|sweep> [options] [trace.jsonl]\nOptions: --capacity N --count N --seed N --max-requests N\nTrace JSONL records contain id, arrival, tokens, and optional prompt_tokens.");
                return Ok(());
            }
            _ if path.is_none() => path = Some(arg),
            _ => return Err("unexpected argument".into()),
        }
    }
    let requests = if cmd == "synthetic" || cmd == "sweep" && path.is_none() {
        synthetic(count, seed).map_err(|e| e.to_string())?
    } else {
        let name = path.ok_or("missing trace path")?;
        let reader: Box<dyn io::BufRead> = if name == "-" {
            Box::new(io::BufReader::new(io::stdin().lock()))
        } else {
            Box::new(BufReader::new(
                File::open(&name).map_err(|e| format!("{name}: {e}"))?,
            ))
        };
        read_trace(reader, max_requests).map_err(|e| e.to_string())?
    };
    match cmd.as_str() {
        "simulate" | "synthetic" => {
            for policy in [Policy::Lru, Policy::AdmissionAware] {
                let result = simulate(&requests, capacity, policy).map_err(|e| e.to_string())?;
                println!(
                    "{}",
                    serde_json::to_string(&json!({"policy":policy,"metrics":result}))
                        .map_err(|e| e.to_string())?
                );
            }
        }
        "sweep" => {
            for policy in [Policy::Lru, Policy::AdmissionAware] {
                for (capacity, metrics) in [0, 8, 16, 32, 64, 128].into_iter().zip(
                    capacity_sweep(&requests, &[0, 8, 16, 32, 64, 128], policy)
                        .map_err(|e| e.to_string())?,
                ) {
                    println!(
                        "{}",
                        serde_json::to_string(
                            &json!({"policy":policy,"capacity":capacity,"metrics":metrics})
                        )
                        .map_err(|e| e.to_string())?
                    );
                }
            }
        }
        _ => return Err("command must be simulate, synthetic, or sweep".into()),
    }
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}
