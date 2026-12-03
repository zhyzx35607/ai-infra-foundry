use io_uring_queue_sim::{run_sweep_report, simulate, Scenario, Sweep};
use serde_json::Value;
use std::io::{self, BufRead};

fn run(value: Value) -> Result<Value, String> {
    if value.get("queue_depths").is_some() {
        let sweep: Sweep = serde_json::from_value(value).map_err(|e| e.to_string())?;
        let report = run_sweep_report(&sweep).map_err(|e| e.to_string())?;
        Ok(serde_json::json!({
            "kind": "sweep",
            "baseline_queue_depth": report.baseline_queue_depth,
            "results": report.results,
            "comparisons": report.comparisons
        }))
    } else {
        let scenario: Scenario = serde_json::from_value(value).map_err(|e| e.to_string())?;
        let result = simulate(&scenario).map_err(|e| e.to_string())?;
        Ok(serde_json::json!({"kind":"result","result":result}))
    }
}

fn main() {
    for (line_no, line) in io::stdin().lock().lines().enumerate() {
        let line = match line {
            Ok(v) => v,
            Err(e) => {
                eprintln!("stdin: {e}");
                std::process::exit(1);
            }
        };
        if line.trim().is_empty() {
            continue;
        }
        let output = serde_json::from_str::<Value>(&line)
            .map_err(|e| e.to_string())
            .and_then(run);
        match output {
            Ok(value) => println!("{}", value),
            Err(e) => {
                eprintln!("line {}: {e}", line_no + 1);
                std::process::exit(2);
            }
        }
    }
}
