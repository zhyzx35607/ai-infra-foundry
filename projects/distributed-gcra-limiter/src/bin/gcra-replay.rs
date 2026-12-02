use distributed_gcra_limiter::{evaluate, Policy, State};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{self, BufRead};

#[derive(Deserialize)]
struct Input {
    version: u8,
    key: String,
    timestamp_ns: i64,
    #[serde(default = "one")]
    cost: i64,
}
fn one() -> i64 { 1 }

#[derive(Serialize)]
struct Output<'a> {
    version: u8,
    key: &'a str,
    timestamp_ns: i64,
    allowed: bool,
    retry_after_ns: i64,
    state_tat_ns: Option<i64>,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 3 {
        return Err("usage: gcra-replay RATE_PER_SECOND BURST < requests.jsonl".into());
    }
    let policy = Policy { rate_per_second: args[1].parse()?, burst: args[2].parse()? };
    let mut states = BTreeMap::<String, State>::new();
    for (line_number, line) in io::stdin().lock().lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() { continue; }
        let request: Input = serde_json::from_str(&line)?;
        if request.version != 1 || request.key.is_empty() {
            return Err(format!("line {}: expected version 1 and non-empty key", line_number + 1).into());
        }
        let state = states.get(&request.key).copied().unwrap_or_default();
        let decision = evaluate(policy, &state, request.timestamp_ns, request.cost)?;
        if decision.allowed { states.insert(request.key.clone(), decision.state); }
        println!("{}", serde_json::to_string(&Output {
            version: 1, key: &request.key, timestamp_ns: request.timestamp_ns,
            allowed: decision.allowed, retry_after_ns: decision.retry_after_ns,
            state_tat_ns: decision.state.tat_ns,
        })?);
    }
    Ok(())
}
