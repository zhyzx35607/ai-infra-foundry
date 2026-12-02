use std::collections::BTreeMap;
use std::io::{self, BufRead};
use wasm_gc_heap_planner::{apply_phase_durations, policy_sweep, replay, Policy, TraceEvent};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let sweep = args.first().map(String::as_str) == Some("--sweep");
    if args.iter().any(|arg| arg != "--sweep") || args.len() > 1 {
        return Err("usage: wasm-gc-heap-planner [--sweep] < trace.jsonl".into());
    }
    let stdin = io::stdin();
    let mut events = Vec::new();
    let mut durations = BTreeMap::new();
    for (line_number, line) in stdin.lock().lines().enumerate() {
        let line = line?;
        if line.trim().is_empty() { continue; }
        let value: serde_json::Value = serde_json::from_str(&line)?;
        if value.get("event").is_some() {
            events.push(serde_json::from_value::<TraceEvent>(value)?);
        } else if let Some(phase) = value.get("phase").and_then(|v| v.as_str()) {
            let duration = value.get("duration_ms").and_then(|v| v.as_u64()).ok_or_else(|| format!("line {}: phase duration_ms must be an unsigned integer", line_number + 1))?;
            durations.insert(phase.to_owned(), duration);
        } else {
            return Err(format!("line {}: expected an event or phase duration record", line_number + 1).into());
        }
    }
    if sweep {
        let result = policy_sweep(&events, &[256, 512, 1024], &[512, 1024, 2048], 1.0);
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        let policy = Policy { allocation_threshold_bytes: 512, heap_limit_bytes: 1024, pause_ms_per_mib: 1.0 };
        let mut summary = replay(&events, &policy);
        apply_phase_durations(&mut summary, &durations);
        println!("{}", serde_json::to_string_pretty(&summary)?);
    }
    Ok(())
}
