use embedding_drift_monitor::{compare, ingest, validate_summary, write_json, Policy, Summary};
use std::{
    env,
    fs::File,
    io::{BufReader, BufWriter},
    process::ExitCode,
};
fn read_summary(path: &str) -> Result<Summary, String> {
    let s: Summary =
        serde_json::from_reader(BufReader::new(File::open(path).map_err(|e| e.to_string())?))
            .map_err(|e| e.to_string())?;
    validate_summary(&s)?;
    Ok(s)
}
fn run() -> Result<u8, String> {
    let a: Vec<String> = env::args().collect();
    if a.len() < 2 {
        return Err("usage: fit <dimension> <input.jsonl> <reference.json> [bins] [max-samples] [projections] | update <reference.json> <input.jsonl> <current.json> [max-samples] | compare <reference.json> <current.jsonl|summary.json> [min-samples] | benchmark [samples]".into());
    }
    match a[1].as_str() {
        "fit" => {
            if a.len() < 5 {
                return Err("fit requires dimension, input JSONL, and output summary".into());
            }
            let dim = a[2].parse().map_err(|_| "invalid dimension")?;
            let bins = if a.len() > 5 {
                a[5].parse().map_err(|_| "invalid bins")?
            } else {
                64
            };
            let max = if a.len() > 6 {
                a[6].parse().map_err(|_| "invalid sample limit")?
            } else {
                1_000_000
            };
            let projections = if a.len() > 7 {
                a[7].parse().map_err(|_| "invalid projection count")?
            } else {
                16
            };
            let mut s = Summary::with_sketch(dim, bins, projections, 0x304)?;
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
        "update" => {
            if a.len() < 5 {
                return Err(
                    "update requires reference, input JSONL, and output current summary".into(),
                );
            }
            let r = read_summary(&a[2])?;
            let mut c = Summary::with_sketch(
                r.dimension,
                r.histograms[0].counts.len(),
                r.projection_count,
                r.projection_seed,
            )?;
            let max = if a.len() > 5 {
                a[5].parse().map_err(|_| "invalid sample limit")?
            } else {
                1_000_000
            };
            ingest(
                BufReader::new(File::open(&a[3]).map_err(|e| e.to_string())?),
                &mut c,
                max,
                1_000_000,
            )?;
            write_json(
                BufWriter::new(File::create(&a[4]).map_err(|e| e.to_string())?),
                &c,
            )?;
            Ok(0)
        }
        "compare" => {
            if a.len() < 4 {
                return Err("compare requires a reference and current JSONL or summary".into());
            }
            let r = read_summary(&a[2])?;
            let path = &a[3];
            let mut c = if path.ends_with(".json") {
                read_summary(path)?
            } else {
                Summary::with_sketch(
                    r.dimension,
                    r.histograms[0].counts.len(),
                    r.projection_count,
                    r.projection_seed,
                )?
            };
            if !path.ends_with(".json") {
                ingest(
                    BufReader::new(File::open(path).map_err(|e| e.to_string())?),
                    &mut c,
                    1_000_000,
                    1_000_000,
                )?;
            }
            let mut p = Policy::default();
            if a.len() > 4 {
                p.min_samples = a[4].parse().map_err(|_| "invalid minimum samples")?
            }
            let report = compare(&r, &c, &p)?;
            write_json(std::io::stdout(), &report)?;
            Ok(if report.status == "drift_detected" {
                1
            } else {
                0
            })
        }
        "benchmark" => {
            let n = if a.len() > 2 {
                a[2].parse::<usize>().map_err(|_| "invalid sample count")?
            } else {
                100_000
            };
            let mut s = Summary::with_sketch(32, 64, 16, 0x304)?;
            let before = s.retained_bytes();
            for i in 0..n {
                let v = (0..32)
                    .map(|d| (((i * 1103515245 + d * 12345) % 65536) as f64) / 32768.0 - 1.0)
                    .collect::<Vec<_>>();
                s.add(&v, n as u64)?
            }
            write_json(
                std::io::stdout(),
                &serde_json::json!({"samples":s.count,"retained_bytes":s.retained_bytes(),"retained_bytes_before":before,"bytes_per_sample_retained":s.retained_bytes() as f64/n.max(1) as f64}),
            )?;
            Ok(0)
        }
        _ => Err("expected fit, update, compare, or benchmark".into()),
    }
}
fn main() -> ExitCode {
    match run() {
        Ok(c) => ExitCode::from(c),
        Err(e) => {
            eprintln!("embedding-drift-monitor: {e}");
            ExitCode::from(2)
        }
    }
}
