use multi_rate_token_bucket_shaper::{
    generate_requests, simulate, Config, InputRecord, QueuePolicy, Request,
};
use std::env;
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::process::ExitCode;

fn run() -> Result<(), String> {
    let mut path = None;
    let mut policy_override = None;
    let mut seed_override = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "replay" => {}
            "--policy" => {
                policy_override = Some(match args.next().as_deref() {
                    Some("fifo") => QueuePolicy::Fifo,
                    Some("deadline") => QueuePolicy::Deadline,
                    _ => return Err("--policy requires fifo or deadline".into()),
                });
            }
            "--seed" => {
                seed_override = Some(
                    args.next()
                        .ok_or("--seed requires an unsigned integer")?
                        .parse::<u64>()
                        .map_err(|_| "--seed requires an unsigned integer")?,
                );
            }
            "-h" | "--help" => {
                println!("Usage: token-bucket-shaper [--policy fifo|deadline] [--seed N] [FILE]\nReads config and request JSONL records from FILE or stdin, writes one deterministic JSON result.");
                return Ok(());
            }
            _ if arg.starts_with('-') => return Err(format!("unknown option {arg}")),
            _ if path.is_none() => path = Some(arg),
            _ => return Err("only one input file may be specified".into()),
        }
    }

    let reader: Box<dyn BufRead> = match path {
        Some(path) => Box::new(BufReader::new(
            File::open(path).map_err(|error| error.to_string())?,
        )),
        None => Box::new(BufReader::new(io::stdin())),
    };
    let mut config: Option<Config> = None;
    let mut requests: Vec<Request> = Vec::new();
    for (line_number, line) in reader.lines().enumerate() {
        let line = line.map_err(|error| error.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let record: InputRecord = serde_json::from_str(&line)
            .map_err(|error| format!("line {}: {error}", line_number + 1))?;
        match record {
            InputRecord::Config(next) => {
                if config.is_some() {
                    return Err(format!("line {}: duplicate config record", line_number + 1));
                }
                config = Some(next);
            }
            InputRecord::Request(request) => requests.push(request),
        }
    }
    let mut config = config.ok_or("input has no config record")?;
    if let Some(policy) = policy_override {
        config.policy = policy;
    }
    if let Some(seed) = seed_override {
        config.seed = seed;
    }
    if let Some(workload) = config.workload.take() {
        if !requests.is_empty() {
            return Err("generated workload cannot be combined with request records".into());
        }
        requests = generate_requests(config.seed, &workload)?;
    }
    let result = simulate(config, requests)?;
    println!(
        "{}",
        serde_json::to_string(&result).map_err(|error| error.to_string())?
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("token-bucket-shaper: {error}");
            ExitCode::FAILURE
        }
    }
}
