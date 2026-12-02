use embedding_drift_analyzer::{analyze, read_bounded, Analysis, Thresholds};
use std::fs::File;
use std::io::{self, BufReader};

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let mut reference = None;
    let mut current = None;
    let mut thresholds = Thresholds::default();
    let mut seed = 42u64;
    let mut projections = 128usize;
    while let Some(arg) = args.next() {
        if arg == "--help" || arg == "-h" {
            println!("embedding-drift-analyzer --reference FILE --current FILE [--seed N] [--projections N] [--centroid-threshold F] [--norm-threshold F] [--projection-threshold F]\nUse - for stdin. Input is JSONL with id, vector, and optional cohort fields.");
            return Ok(());
        }
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {arg}"))?;
        match arg.as_str() {
            "--reference" => reference = Some(value),
            "--current" => current = Some(value),
            "--seed" => seed = value.parse()?,
            "--projections" => projections = value.parse()?,
            "--centroid-threshold" => thresholds.centroid_shift = value.parse()?,
            "--norm-threshold" => thresholds.norm_shift = value.parse()?,
            "--projection-threshold" => thresholds.projection_distance = value.parse()?,
            _ => return Err(format!("unknown argument {arg}").into()),
        }
    }
    let reference = load(reference.ok_or("--reference is required")?)?;
    let current = load(current.ok_or("--current is required")?)?;
    let result: Analysis = analyze(&reference, &current, &thresholds, seed, projections)?;
    println!("{}", serde_json::to_string(&result)?);
    Ok(())
}

fn load(
    path: String,
) -> Result<Vec<embedding_drift_analyzer::VectorRecord>, Box<dyn std::error::Error>> {
    if path == "-" {
        return Ok(read_bounded(BufReader::new(io::stdin().lock()))?);
    }
    Ok(read_bounded(BufReader::new(File::open(path)?))?)
}
