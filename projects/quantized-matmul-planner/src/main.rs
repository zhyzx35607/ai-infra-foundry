use quantized_matmul_planner::{plan, Hardware, Workload};
use std::{env, fs, process};

#[derive(serde::Deserialize)]
struct Input {
    schema_version: u32,
    workload: Workload,
    hardware: Hardware,
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let path = args
        .next()
        .ok_or("usage: quantized-matmul-planner <input.json>")?;
    if args.next().is_some() {
        return Err("expected one input path".into());
    }
    let input: Input = serde_json::from_slice(&fs::read(path)?)?;
    if input.schema_version != 1 {
        return Err(format!("unsupported input schema_version {}", input.schema_version).into());
    }
    let result = plan(&input.workload, &input.hardware);
    println!("{}", serde_json::to_string_pretty(&result)?);
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("quantized-matmul-planner: {error}");
        process::exit(2);
    }
}
