use quantized_kernel_evaluator::{evaluate, Fixture};
use std::{env, fs, process};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let path = args
        .next()
        .ok_or("usage: quantized-kernel-evaluator <fixture.json>")?;
    if args.next().is_some() {
        return Err("expected one fixture path".into());
    }
    let data = fs::read(path)?;
    if data.len() > quantized_kernel_evaluator::MAX_FIXTURE_BYTES {
        return Err("fixture exceeds 16 MiB limit".into());
    }
    let fixture: Fixture = serde_json::from_slice(&data)?;
    let report = evaluate(&fixture).map_err(std::io::Error::other)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("quantized-kernel-evaluator: {error}");
        process::exit(2);
    }
}
