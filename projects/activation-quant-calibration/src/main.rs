use activation_quant_calibration::{analyze, Tensor};
use std::{
    env,
    fs::File,
    io::{self, Read},
};

fn run() -> Result<(), String> {
    let mut input = None;
    let mut output = None;
    let mut bits = 8_u8;
    let mut axis = 0_usize;
    let mut percentile = 99.9_f64;
    let mut bins = 2048_usize;
    let mut max_bytes = 64_000_000_usize;
    let mut max_values = 10_000_000_usize;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {arg}"))?;
        match arg.as_str() {
            "--input" => input = Some(value),
            "--output" => output = Some(value),
            "--bits" => bits = value.parse().map_err(|_| "invalid bits")?,
            "--axis" => axis = value.parse().map_err(|_| "invalid axis")?,
            "--percentile" => percentile = value.parse().map_err(|_| "invalid percentile")?,
            "--histogram-bins" => bins = value.parse().map_err(|_| "invalid histogram bins")?,
            "--max-bytes" => max_bytes = value.parse().map_err(|_| "invalid max bytes")?,
            "--max-values" => max_values = value.parse().map_err(|_| "invalid max values")?,
            _ => return Err(format!("unknown option {arg}")),
        }
    }
    let path = input.ok_or("--input is required")?;
    let reader = io::BufReader::new(File::open(path).map_err(|e| e.to_string())?);
    let mut text = String::new();
    reader
        .take(max_bytes as u64 + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() > max_bytes {
        return Err("input exceeds max_bytes".into());
    }
    let mut tensors = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let tensor =
            serde_json::from_str::<Tensor>(line).map_err(|e| format!("line {}: {e}", i + 1))?;
        tensors.push(tensor);
    }
    let report =
        analyze(tensors, bits, axis, percentile, bins, max_values).map_err(|e| e.to_string())?;
    let json = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())? + "\n";
    if let Some(path) = output {
        std::fs::write(path, json).map_err(|e| e.to_string())?;
    } else {
        print!("{json}");
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("activation-quant-calibration: {e}");
        std::process::exit(2);
    }
}
