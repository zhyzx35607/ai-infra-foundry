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
    while let Some(arg) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {arg}"))?;
        match arg.as_str() {
            "--reference" => reference = Some(value),
            "--current" => current = Some(value),
            "--mean-threshold" => thresholds.mean_shift = value.parse()?,
            "--variance-threshold" => thresholds.variance_shift = value.parse()?,
            "--norm-threshold" => thresholds.norm_shift = value.parse()?,
            "--neighborhood-threshold" => thresholds.neighborhood_delta = value.parse()?,
            _ => return Err(format!("unknown argument {arg}").into()),
        }
    }
    let reference = load(reference.ok_or("--reference is required")?)?;
    let current = load(current.ok_or("--current is required")?)?;
    let result: Analysis = analyze(&reference, &current, &thresholds)?;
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
