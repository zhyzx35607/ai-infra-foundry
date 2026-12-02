use std::io::{self, BufRead};

fn main() {
    if let Err(error) = run() {
        eprintln!("gpu-memory-map: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let stdin = io::stdin();
    let mut reports = Vec::new();
    for (line_number, line) in stdin.lock().lines().enumerate() {
        let line = line.map_err(|e| format!("read stdin: {e}"))?;
        if line.trim().is_empty() { continue; }
        let workload: gpu_memory_map::Workload = serde_json::from_str(&line)
            .map_err(|e| format!("line {}: invalid workload JSON: {e}", line_number + 1))?;
        let report = workload.analyze().map_err(|e| format!("line {}: {e}", line_number + 1))?;
        reports.push(serde_json::to_string(&report).map_err(|e| format!("serialize report: {e}"))?);
    }
    if reports.is_empty() { return Err("expected at least one JSONL workload on stdin".into()); }
    for report in reports { println!("{report}"); }
    Ok(())
}
