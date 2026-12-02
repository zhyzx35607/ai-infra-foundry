use quant_calibration_engine::{calibrate, Config};
use serde::Deserialize;
use std::io::{self, BufRead};

#[derive(Deserialize)]
struct Workload {
    seed: u64,
    distribution: String,
    count: usize,
    config: Config,
}

fn samples(seed: u64, distribution: &str, count: usize) -> Result<Vec<f64>, String> {
    let mut state = seed.max(1);
    let mut out = Vec::with_capacity(count);
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state as f64) / (u64::MAX as f64)
    };
    while out.len() < count {
        let u = next().clamp(1e-12, 1.0 - 1e-12);
        let v = next();
        match distribution {
            "uniform" => out.push(2.0 * u - 1.0),
            "normal" => out.push((-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()),
            "outlier" => out.push(if out.len() % 100 == 0 {
                (2.0 * u - 1.0) * 12.0
            } else {
                (-2.0 * u.ln()).sqrt() * (std::f64::consts::TAU * v).cos()
            }),
            _ => return Err(format!("unsupported distribution: {distribution}")),
        }
    }
    Ok(out)
}
fn main() {
    for (line_no, line) in io::stdin().lock().lines().enumerate() {
        let result = (|| -> Result<_, String> {
            let line = line.map_err(|e| e.to_string())?;
            let w: Workload = serde_json::from_str(&line).map_err(|e| e.to_string())?;
            if w.count > w.config.max_samples {
                return Err("count exceeds configured max_samples".into());
            }
            let data = samples(w.seed, &w.distribution, w.count)?;
            calibrate(data, &w.config).map_err(|e| e.to_string())
        })();
        match result {
            Ok(row) => println!("{}", serde_json::to_string(&row).unwrap()),
            Err(e) => {
                eprintln!("line {}: {}", line_no + 1, e);
                std::process::exit(2);
            }
        }
    }
}
