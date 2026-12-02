use quantized_kernel_dispatch::{
    compare, plan, BenchmarkInput, KernelCapability, Policy, Workload,
};
use serde::Deserialize;
use std::{env, fs, process};

#[derive(Deserialize)]
struct PlanInput {
    schema_version: u32,
    workload: Workload,
    candidates: Vec<KernelCapability>,
    policy: Policy,
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let mode = args.next().unwrap_or_else(|| "plan".to_string());
    let path = args
        .next()
        .ok_or("usage: quantized-kernel-dispatch <plan|compare> <input.json>")?;
    if args.next().is_some() {
        return Err("expected one input path".into());
    }
    let bytes = fs::read(path)?;
    let output = match mode.as_str() {
        "plan" => {
            let input: PlanInput = serde_json::from_slice(&bytes)?;
            if input.schema_version != 1 {
                return Err(
                    format!("unsupported input schema_version {}", input.schema_version).into(),
                );
            }
            serde_json::to_value(plan(&input.workload, &input.candidates, &input.policy))?
        }
        "compare" => {
            let input: BenchmarkInput = serde_json::from_slice(&bytes)?;
            if input.schema_version != 1 {
                return Err(
                    format!("unsupported input schema_version {}", input.schema_version).into(),
                );
            }
            serde_json::to_value(compare(&input))?
        }
        _ => return Err(format!("unknown mode {mode:?}, expected plan or compare").into()),
    };
    println!("{}", serde_json::to_string_pretty(&output)?);
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("quantized-kernel-dispatch: {error}");
        process::exit(2);
    }
}
