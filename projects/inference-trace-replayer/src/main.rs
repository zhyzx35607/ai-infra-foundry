use inference_trace_replayer::{compare, parse_trace, Config};
use std::env;
use std::fs;
use std::process::ExitCode;

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.len() < 3 { return Err("usage: inference-trace-replayer TRACE.jsonl CONFIG.json [CONFIG.json ...]".into()); }
    let trace_text = fs::read_to_string(&args[0]).map_err(|e| format!("cannot read trace {}: {e}", args[0]))?;
    let requests = parse_trace(&trace_text, 1_000_000)?;
    let mut configs = Vec::new();
    for path in &args[1..] {
        let contents = fs::read_to_string(path).map_err(|e| format!("cannot read config {path}: {e}"))?;
        let config: Config = serde_json::from_str(&contents).map_err(|e| format!("invalid config {path}: {e}"))?;
        config.validate()?;
        configs.push(config);
    }
    let result = compare(&configs, &requests)?;
    println!("{}", serde_json::to_string(&result).map_err(|e| format!("cannot serialize output: {e}"))?);
    Ok(())
}

fn main() -> ExitCode {
    match run() { Ok(()) => ExitCode::SUCCESS, Err(error) => { eprintln!("{error}"); ExitCode::FAILURE } }
}
