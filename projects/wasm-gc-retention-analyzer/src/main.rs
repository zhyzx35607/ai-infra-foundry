use std::fs::File;
use std::io::{self, BufReader};
use wasm_gc_retention_analyzer::{analyze, parse_snapshot};

fn main() {
    if let Err(error) = run() {
        eprintln!("wasm-gc-retention-analyzer: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let path = std::env::args()
        .nth(1)
        .ok_or_else(|| "usage: wasm-gc-retention-analyzer <snapshot.json>".to_string())?;
    if std::env::args().nth(2).is_some() {
        return Err("usage: wasm-gc-retention-analyzer <snapshot.json>".into());
    }
    let snapshot = parse_snapshot(BufReader::new(File::open(path).map_err(|e| e.to_string())?))?;
    let report = analyze(&snapshot)?;
    serde_json::to_writer_pretty(io::stdout().lock(), &report)
        .map_err(|e| format!("write report: {e}"))?;
    println!();
    Ok(())
}
