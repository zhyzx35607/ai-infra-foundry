use llm_routing_calibrator::{
    replay, sweep, synthetic_fixture, OutcomeEvent, Policy, RequestEvent,
};
use std::{
    env,
    fs::File,
    io::{self, Read, Write},
};

const MAX_BYTES: u64 = 64 * 1024 * 1024;

fn read(path: &str) -> Result<String, String> {
    let file = File::open(path).map_err(|e| e.to_string())?;
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err("input exceeds 64 MiB limit".into());
    }
    String::from_utf8(bytes).map_err(|e| e.to_string())
}

fn parse_lines<T: serde::de::DeserializeOwned>(input: &str) -> Result<Vec<T>, String> {
    let mut values = Vec::new();
    for (index, line) in input.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        values.push(serde_json::from_str(line).map_err(|e| format!("line {}: {e}", index + 1))?);
        if values.len() > llm_routing_calibrator::MAX_EVENTS {
            return Err("event count exceeds limit".into());
        }
    }
    Ok(values)
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let output = match args.first().map(String::as_str) {
        Some("sweep") => {
            if !(args.len() == 2 || args.len() == 3) {
                return Err("usage: llm-routing-calibrator sweep SEED [COUNT]".into());
            }
            let seed = args.get(1).ok_or("usage: llm-routing-calibrator sweep SEED [COUNT]")?.parse::<u64>().map_err(|_| "seed must be an unsigned integer")?;
            let count = args.get(2).map(|s| s.parse::<usize>().map_err(|_| "count must be an unsigned integer")).transpose()?.unwrap_or(100);
            if count > llm_routing_calibrator::MAX_SYNTHETIC_REQUESTS {
                return Err(format!(
                    "count exceeds synthetic request limit ({})",
                    llm_routing_calibrator::MAX_SYNTHETIC_REQUESTS
                ));
            }
            let (requests, outcomes) = synthetic_fixture(seed, count);
            serde_json::to_string_pretty(&sweep(seed, &requests, &outcomes).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?
        }
        Some("replay") if args.len() == 4 => {
            let policy: Policy = serde_json::from_str(&read(&args[1])?).map_err(|e| format!("invalid policy: {e}"))?;
            let requests = parse_lines::<RequestEvent>(&read(&args[2])?)?;
            let outcomes = parse_lines::<OutcomeEvent>(&read(&args[3])?)?;
            serde_json::to_string_pretty(&replay(&policy, &requests, &outcomes).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?
        }
        _ => return Err("usage: llm-routing-calibrator sweep SEED [COUNT] | replay POLICY.json REQUESTS.jsonl OUTCOMES.jsonl".into()),
    };
    let mut stdout = io::stdout().lock();
    writeln!(stdout, "{output}").map_err(|e| e.to_string())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}
