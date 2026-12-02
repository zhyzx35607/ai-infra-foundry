use http_cache_semantics_sim::{replay, Event, Policy};
use std::{
    env,
    fs::File,
    io::{self, BufRead, BufReader},
    process::ExitCode,
};

fn run() -> Result<(), String> {
    let mut path = None;
    let args = env::args().skip(1);
    for arg in args {
        match arg.as_str() {
            "--max-events" => {}
            "-h" | "--help" => {
                println!("Usage: http-cache-semantics-sim [FILE]\nReads JSONL events (and optional policy record) from FILE or stdin; emits deterministic JSON.");
                return Ok(());
            }
            _ if arg.starts_with('-') => return Err(format!("unknown option {arg}")),
            _ if path.is_none() => path = Some(arg),
            _ => return Err("only one input file may be specified".into()),
        }
    }
    let reader: Box<dyn BufRead> = match path {
        Some(p) => Box::new(BufReader::new(File::open(p).map_err(|e| e.to_string())?)),
        None => Box::new(BufReader::new(io::stdin())),
    };
    let mut events = Vec::new();
    let mut policy = Policy::default();
    for (n, line) in reader.lines().enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let value: serde_json::Value =
            serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", n + 1))?;
        if value.get("type").and_then(|v| v.as_str()) == Some("policy") {
            policy = serde_json::from_value(value.get("policy").cloned().unwrap_or(value))
                .map_err(|e| format!("line {}: {e}", n + 1))?;
        } else {
            events.push(
                serde_json::from_value::<Event>(value)
                    .map_err(|e| format!("line {}: {e}", n + 1))?,
            );
        }
    }
    let result = replay(&events, policy)?;
    println!(
        "{}",
        serde_json::to_string(&result).map_err(|e| e.to_string())?
    );
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("http-cache-semantics-sim: {e}");
            ExitCode::FAILURE
        }
    }
}
