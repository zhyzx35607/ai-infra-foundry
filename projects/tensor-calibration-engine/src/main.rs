use serde::{Deserialize, Serialize};
use std::io::{self, BufRead};
use tensor_calibration_engine::{Calibrator, Config, QuantizationPlan, Strategy};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    version: u32,
    tensor: String,
    samples: Vec<f64>,
    config: Config,
    strategy: Strategy,
}
#[derive(Serialize)]
struct Report {
    version: u32,
    tensor: String,
    plan: QuantizationPlan,
}

fn main() {
    if let Err(error) = run() {
        eprintln!("tensor-calibration-engine: {error}");
        std::process::exit(2);
    }
}
fn run() -> Result<(), String> {
    for (index, line) in io::stdin().lock().lines().enumerate() {
        let line = line.map_err(|e| e.to_string())?;
        if line.trim().is_empty() {
            continue;
        }
        let record: Record =
            serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", index + 1))?;
        if record.version != 1 {
            return Err(format!(
                "line {}: unsupported record version {}",
                index + 1,
                record.version
            ));
        }
        if record.tensor.trim().is_empty() {
            return Err(format!("line {}: tensor must not be empty", index + 1));
        }
        let mut calibrator =
            Calibrator::new(record.config).map_err(|e| format!("line {}: {e}", index + 1))?;
        for sample in record.samples {
            calibrator
                .observe(sample)
                .map_err(|e| format!("line {}: {e}", index + 1))?;
        }
        let plan = calibrator
            .plan(record.strategy)
            .map_err(|e| format!("line {}: {e}", index + 1))?;
        serde_json::to_writer(
            io::stdout().lock(),
            &Report {
                version: 1,
                tensor: record.tensor,
                plan,
            },
        )
        .map_err(|e| e.to_string())?;
        println!();
    }
    Ok(())
}
