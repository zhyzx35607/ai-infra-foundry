use std::{env, fs, io::{self, Read}};

const MAX_INPUT_BYTES: u64 = 16 * 1024 * 1024;

fn main() {
    if let Err(error) = run() {
        eprintln!("onnx-quantization-analyzer: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut args = env::args_os().skip(1);
    let input = if let Some(path) = args.next() {
        if args.next().is_some() { return Err("usage: onnx-quantization-analyzer [INPUT.json]".into()); }
        let metadata = fs::metadata(&path).map_err(|e| format!("cannot inspect input: {e}"))?;
        if metadata.len() > MAX_INPUT_BYTES { return Err("input exceeds 16 MiB limit".into()); }
        fs::read_to_string(path).map_err(|e| format!("cannot read input: {e}"))?
    } else {
        let mut value = String::new();
        io::stdin().take(MAX_INPUT_BYTES + 1).read_to_string(&mut value).map_err(|e| e.to_string())?;
        if value.len() as u64 > MAX_INPUT_BYTES { return Err("input exceeds 16 MiB limit".into()); }
        value
    };
    let report = onnx_quantization_analyzer::analyze_json(&input)?;
    serde_json::to_writer(io::stdout().lock(), &report).map_err(|e| e.to_string())?;
    println!();
    Ok(())
}
