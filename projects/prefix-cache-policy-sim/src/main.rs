use prefix_cache_policy_sim::{
    generate, read_trace, simulate, write_trace, Config, Generator, Policy,
};
use std::{
    collections::BTreeSet,
    env,
    fs::File,
    io::{BufReader, BufWriter},
    process::ExitCode,
};

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("generate") if args.len() == 3 => {
            let count = args[1].parse().map_err(|_| "invalid request count")?;
            let rows = generate(&Generator {
                seed: 1,
                requests: count,
                tenants: 4,
                prefixes: 64,
                max_tokens: 8,
                skew_percent: 70,
            })?;
            write_trace(
                &mut BufWriter::new(File::create(&args[2]).map_err(|e| e.to_string())?),
                &rows,
            )
        }
        Some("simulate") if args.len() == 4 => {
            let rows = read_trace(BufReader::new(
                File::open(&args[1]).map_err(|e| e.to_string())?,
            ))?;
            let config: Config = serde_json::from_str(
                &std::fs::read_to_string(&args[3]).map_err(|e| e.to_string())?,
            )
            .map_err(|e| e.to_string())?;
            let capacity = args[2].parse().map_err(|_| "invalid capacity")?;
            let mut config = config;
            config.capacity_tokens = capacity;
            for policy in Policy::all() {
                let report = simulate(&rows, &config, policy)?;
                println!("{}", serde_json::to_string(&report).map_err(|e| e.to_string())?);
            }
            Ok(())
        }
        Some("sweep") if args.len() == 4 => {
            let rows = read_trace(BufReader::new(
                File::open(&args[1]).map_err(|e| e.to_string())?,
            ))?;
            let nodes: usize = args[3].parse().map_err(|_| "invalid node capacity")?;
            let mut seen = BTreeSet::new();
            for text in args[2].split(',') {
                let capacity = text.parse().map_err(|_| "invalid sweep capacity")?;
                if !seen.insert(capacity) {
                    continue;
                }
                let config = Config {
                    capacity_tokens: capacity,
                    capacity_nodes: nodes,
                    quotas: Default::default(),
                };
                for policy in Policy::all() {
                    let report = simulate(&rows, &config, policy)?;
                    println!("{}", serde_json::to_string(&report).map_err(|e| e.to_string())?);
                }
            }
            Ok(())
        }
        _ => Err("usage: prefix-cache-policy-sim generate REQUESTS TRACE.jsonl | simulate TRACE.jsonl CAPACITY_TOKENS CONFIG.json | sweep TRACE.jsonl CAPACITY1,CAPACITY2 NODE_CAPACITY".into()),
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
