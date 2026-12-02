use gpu_kernel_trace_attributor::{analyze, Input, MAX_INPUT_BYTES};
use std::{env, fs, process};
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let path = args
        .next()
        .ok_or("usage: gpu-kernel-trace-attributor <input.json>")?;
    if args.next().is_some() {
        return Err("expected one input path".into());
    }
    let bytes = fs::read(path)?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err("input exceeds 16 MiB limit".into());
    }
    let input: Input = serde_json::from_slice(&bytes)?;
    println!(
        "{}",
        serde_json::to_string_pretty(&analyze(&input).map_err(std::io::Error::other)?)?
    );
    Ok(())
}
fn main() {
    if let Err(error) = run() {
        eprintln!("gpu-kernel-trace-attributor: {error}");
        process::exit(2);
    }
}
