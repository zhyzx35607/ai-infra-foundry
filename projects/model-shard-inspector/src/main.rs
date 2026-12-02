use model_shard_inspector::{compare, inspect, parse_bounded, MAX_INPUT_BYTES};
use std::{
    env,
    fs::File,
    io::{self, Read},
    process,
};

fn read(path: &str) -> Result<Vec<u8>, String> {
    let mut bytes = Vec::new();
    let input: Box<dyn Read> = if path == "-" {
        Box::new(io::stdin())
    } else {
        Box::new(File::open(path).map_err(|e| format!("{path}: {e}"))?)
    };
    input
        .take((MAX_INPUT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(format!("metadata exceeds {MAX_INPUT_BYTES} byte limit"));
    }
    Ok(bytes)
}

fn manifest(path: &str) -> Result<model_shard_inspector::Manifest, String> {
    parse_bounded(&read(path)?)
}

fn run() -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let output = match args.as_slice() {
        [command, input] if command == "inspect" => {
            serde_json::to_value(inspect(&manifest(input)?)).map_err(|e| e.to_string())?
        }
        [command, before, after] if command == "compare" => {
            serde_json::to_value(compare(&manifest(before)?, &manifest(after)?))
                .map_err(|e| e.to_string())?
        }
        _ => {
            return Err(
                "usage: model-shard-inspector inspect <manifest|-> | compare <before> <after>"
                    .into(),
            )
        }
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&output).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(1);
    }
}
