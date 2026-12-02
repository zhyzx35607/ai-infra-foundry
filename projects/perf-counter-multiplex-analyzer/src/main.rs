use perf_counter_multiplex_analyzer::{analyze, parse_json, MAX_INPUT_BYTES};
use std::io::{self, Read};

fn main() {
    if let Err(error) = run() {
        eprintln!("perf-counter-analyzer: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let args = std::env::args().skip(1);
    let mut path = None;
    for arg in args {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("Usage: perf-counter-analyzer [INPUT.json|-]\nReads bounded JSON and writes a deterministic JSON analysis report.");
                return Ok(());
            }
            value if value.starts_with('-') && value != "-" => return Err(format!("unknown option {value}")),
            value if path.is_none() => path = Some(value.to_owned()),
            _ => return Err("expected at most one input path".into()),
        }
    }
    let mut bytes = Vec::new();
    match path.as_deref() {
        Some("-") | None => io::stdin().take((MAX_INPUT_BYTES + 1) as u64).read_to_end(&mut bytes).map_err(|e| e.to_string())?,
        Some(path) => std::fs::File::open(path).map_err(|e| e.to_string())?.take((MAX_INPUT_BYTES + 1) as u64).read_to_end(&mut bytes).map_err(|e| e.to_string())?,
    };
    let input = parse_json(&bytes)?;
    let report = analyze(input)?;
    serde_json::to_writer_pretty(io::stdout().lock(), &report).map_err(|e| e.to_string())?;
    println!();
    Ok(())
}
