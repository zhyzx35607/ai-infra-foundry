use inference_queue::{generate, simulate, Config, Policy, Request};
use std::env;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Write};

fn usage() {
    eprintln!("Usage:\n  inference-queue generate --seed N --count N --output FILE [--arrival-gap-ms N]\n  inference-queue sweep --input FILE [--policies fifo,shortest-work,deadline-aware] [--max-batch N]");
}
fn value(args: &[String], key: &str, default: &str) -> String {
    args.iter()
        .position(|x| x == key)
        .and_then(|i| args.get(i + 1))
        .cloned()
        .unwrap_or_else(|| default.into())
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("generate") => {
            let seed = value(&args, "--seed", "1").parse()?;
            let count = value(&args, "--count", "100").parse()?;
            let gap = value(&args, "--arrival-gap-ms", "1").parse()?;
            let path = value(&args, "--output", "-");
            let mut out: Box<dyn Write> = if path == "-" {
                Box::new(io::stdout())
            } else {
                Box::new(File::create(path)?)
            };
            for request in generate(seed, count, gap) {
                writeln!(out, "{}", serde_json::to_string(&request)?)?;
            }
        }
        Some("sweep") => {
            let path = value(&args, "--input", "-");
            let input: Box<dyn BufRead> = if path == "-" {
                Box::new(BufReader::new(io::stdin()))
            } else {
                Box::new(BufReader::new(File::open(path)?))
            };
            let requests: Vec<Request> = input
                .lines()
                .map_while(Result::ok)
                .filter(|line| !line.trim().is_empty())
                .map(|line| serde_json::from_str(&line))
                .collect::<Result<_, _>>()?;
            let policies = value(&args, "--policies", "fifo,shortest-work,deadline-aware");
            let config = Config {
                max_batch: value(&args, "--max-batch", "8").parse()?,
                ..Config::default()
            };
            let summaries: Vec<_> = policies
                .split(',')
                .map(|p| simulate(&requests, Policy::parse(p)?, &config))
                .collect::<Result<_, String>>()?;
            println!("{}", serde_json::to_string_pretty(&summaries)?);
        }
        _ => usage(),
    }
    Ok(())
}
