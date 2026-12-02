use otel_tail_sampling_engine::{parse_spans, Config, Engine};
use serde_json::Value;
use std::{env, fs::File, io::{BufRead, BufReader, Write}, path::PathBuf};

fn main() { if let Err(e) = run() { eprintln!("otel-tail-sampling-engine: {e}"); std::process::exit(2); } }
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut input = None; let mut config_path = None; let mut budget = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() { match arg.as_str() {
        "--memory-budget" => budget = Some(args.next().ok_or("--memory-budget needs bytes")?.parse::<usize>()?),
        "-h" | "--help" => { println!("Replay OTLP JSONL spans\nUSAGE: otel-tail-sampling-engine [--memory-budget BYTES] INPUT.jsonl POLICY.json"); return Ok(()); },
        _ if arg.starts_with('-') => return Err(format!("unknown option {arg}").into()),
        _ if input.is_none() => input = Some(PathBuf::from(arg)), _ if config_path.is_none() => config_path = Some(PathBuf::from(arg)),
        _ => return Err("too many positional arguments".into()),
    }}
    let input = input.ok_or("expected INPUT.jsonl")?; let config_path = config_path.ok_or("expected POLICY.json")?;
    let mut config: Config = serde_json::from_reader(File::open(config_path)?)?;
    if let Some(bytes) = budget { config.max_buffer_bytes = bytes; }
    let mut engine = Engine::new(config)?; let reader = BufReader::new(File::open(input)?); let mut decisions = Vec::new();
    for (n, line) in reader.lines().enumerate() { let line = line?; if line.trim().is_empty() { continue; }
        let value: Value = serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", n + 1))?;
        for span in parse_spans(&value).map_err(|e| format!("line {}: {e}", n + 1))? { decisions.extend(engine.ingest(span)); }
    }
    decisions.extend(engine.finish());
    let retained = decisions.iter().filter(|d| d.retained).count();
    let output = serde_json::json!({"decisions": decisions, "summary": {"traces": decisions.len(), "retained": retained, "dropped": decisions.len()-retained, "memory_budget_bytes": budget.unwrap_or_else(|| engine.counters.peak_buffer_bytes.max(1)), "peak_buffer_bytes": engine.counters.peak_buffer_bytes, "counters": engine.counters}});
    serde_json::to_writer_pretty(std::io::stdout().lock(), &output)?; std::io::stdout().lock().write_all(b"\n")?; Ok(())
}
