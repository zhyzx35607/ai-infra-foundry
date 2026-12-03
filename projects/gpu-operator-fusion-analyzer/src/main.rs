use gpu_operator_fusion_analyzer::{analyze, model::Program};
use std::{
    fs::File,
    io::{self, Read, Write},
};

const MAX_INPUT_BYTES: usize = 16 * 1024 * 1024;

fn main() {
    if let Err(error) = run() {
        eprintln!("gpu-operator-fusion-analyzer: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let input_path = match args.next() {
        Some(argument) if argument == "--help" || argument == "-h" => {
            println!("Usage: gpu-operator-fusion-analyzer [PROGRAM.json]\nReads one version-1 tensor program from the named file or stdin and writes a deterministic JSON analysis.");
            return Ok(());
        }
        argument => argument,
    };
    if args.next().is_some() {
        return Err("expected at most one input path".into());
    }

    let mut input: Box<dyn Read> = match input_path {
        Some(path) => Box::new(File::open(path).map_err(|error| error.to_string())?),
        None => Box::new(io::stdin()),
    };
    let mut bytes = Vec::new();
    input
        .by_ref()
        .take(MAX_INPUT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(format!("input exceeds {MAX_INPUT_BYTES} bytes"));
    }

    let program: Program =
        serde_json::from_slice(&bytes).map_err(|error| format!("invalid program JSON: {error}"))?;
    let report = analyze(&program)?;
    let stdout = io::stdout();
    let mut output = stdout.lock();
    serde_json::to_writer(&mut output, &report).map_err(|error| error.to_string())?;
    output.write_all(b"\n").map_err(|error| error.to_string())?;
    Ok(())
}
