use gpu_memory_planner::{sweep, Workload};
use std::io::{self, BufRead};

fn run() -> Result<(), String> {
    let stdin = io::stdin();
    let mut stdout = io::BufWriter::new(io::stdout().lock());
    for (line_number, line) in stdin.lock().lines().enumerate() {
        let line = line.map_err(|error| error.to_string())?;
        if line.trim().is_empty() { continue; }
        let request: serde_json::Value = serde_json::from_str(&line).map_err(|error| format!("line {}: {error}", line_number + 1))?;
        let workload: Workload = serde_json::from_value(request.get("workload").cloned().unwrap_or(request.clone())).map_err(|error| format!("line {}: {error}", line_number + 1))?;
        let result = if let Some(values) = request.get("capacity_sweep") {
            let values: Vec<u64> = serde_json::from_value(values.clone()).map_err(|error| format!("line {} capacity_sweep: {error}", line_number + 1))?;
            serde_json::json!({"schema_version": 1, "capacity_sweep": values, "plans": sweep(&workload, &values)?})
        } else { serde_json::to_value(workload.plan()?).map_err(|error| error.to_string())? };
        serde_json::to_writer(&mut stdout, &result).map_err(|error| error.to_string())?;
        use std::io::Write;
        writeln!(stdout).map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn main() { if let Err(error) = run() { eprintln!("{error}"); std::process::exit(2); } }
