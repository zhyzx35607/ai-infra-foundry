use embedding_drift_monitor::{compare, ingest, write_json, Policy, Summary};
use std::{
    env,
    fs::File,
    io::{BufReader, BufWriter},
    process::ExitCode,
};
fn run() -> Result<u8, String> {
    let a: Vec<String> = env::args().collect();
    if a.len() < 4 {
        return Err("usage: embedding-drift-monitor reference <dimension> <input.jsonl> <summary.json> [max-samples] | evaluate <reference.json> <current.jsonl> [min-samples]".into());
    }
    match a[1].as_str() {
        "reference" => {
            let dim = a[2].parse().map_err(|_| "invalid dimension")?;
            let max = if a.len() > 5 {
                a[5].parse().map_err(|_| "invalid sample limit")?
            } else {
                10_000_000
            };
            let mut s = Summary::new(dim, 64)?;
            ingest(
                BufReader::new(File::open(&a[3]).map_err(|e| e.to_string())?),
                &mut s,
                max,
                1_000_000,
            )?;
            if s.count == 0 {
                return Err("input contains no embeddings".into());
            }
            write_json(
                BufWriter::new(File::create(&a[4]).map_err(|e| e.to_string())?),
                &s,
            )?;
            Ok(0)
        }
        "evaluate" => {
            let r: Summary = serde_json::from_reader(BufReader::new(
                File::open(&a[2]).map_err(|e| e.to_string())?,
            ))
            .map_err(|e| e.to_string())?;
            let max = 10_000_000;
            let mut s = Summary::new(r.dimension, r.norm_histogram.bins)?;
            ingest(
                BufReader::new(File::open(&a[3]).map_err(|e| e.to_string())?),
                &mut s,
                max,
                1_000_000,
            )?;
            let mut p = Policy::default();
            if a.len() > 4 {
                p.min_samples = a[4].parse().map_err(|_| "invalid minimum samples")?
            }
            let report = compare(&r, &s, &p)?;
            write_json(std::io::stdout(), &report)?;
            Ok(if report.status == "drift_detected" {
                1
            } else {
                0
            })
        }
        _ => Err("expected reference or evaluate".into()),
    }
}
fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("embedding-drift-monitor: {e}");
            ExitCode::from(2)
        }
    }
}
