use prefix_cache_policy_simulator::{generate, parse_trace_jsonl, results_jsonl};
use std::io::{self, Read, Write};

fn value(args: &[String], name: &str, default: usize) -> usize {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(default)
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let capacity = value(&args, "--capacity", 256);
    let trace = if args.iter().any(|a| a == "--generate") {
        let seed = value(&args, "--seed", 1) as u64;
        let count = value(&args, "--requests", 100);
        let vocab = value(&args, "--vocab", 128);
        let max_len = value(&args, "--max-len", 32);
        let models = value(&args, "--models", 2);
        generate(seed, count, vocab, max_len, models)
    } else {
        let mut input = String::new();
        io::stdin().read_to_string(&mut input)?;
        parse_trace_jsonl(&input)?
    };
    let stdout = io::stdout();
    let mut out = stdout.lock();
    for line in results_jsonl(&trace, capacity)? {
        writeln!(out, "{line}")?;
    }
    Ok(())
}
