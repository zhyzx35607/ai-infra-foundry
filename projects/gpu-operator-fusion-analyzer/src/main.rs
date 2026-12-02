use gpu_operator_fusion_analyzer::{analyze, Workload};
use std::{env, fs, process};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let path = args.next().ok_or("usage: gpu-operator-fusion-analyzer <input.json>")?;
    if args.next().is_some() {
        return Err("expected one input path".into());
    }
    let data = fs::read(path)?;
    if data.len() > gpu_operator_fusion_analyzer::MAX_INPUT_BYTES {
        return Err("input exceeds 16 MiB limit".into());
    }
    let workload: Workload = serde_json::from_slice(&data)?;
    let report = analyze(&workload).map_err(std::io::Error::other)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("gpu-operator-fusion-analyzer: {error}");
        process::exit(2);
    }
}
