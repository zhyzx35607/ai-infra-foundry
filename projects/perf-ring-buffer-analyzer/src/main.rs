use perf_ring_buffer_analyzer::{analyze, parse, Limits};
use std::{
    fs::File,
    io::{self, BufReader, Write},
};

fn main() {
    if let Err(error) = run() {
        eprintln!("perf-ring-buffer-analyzer: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut limits = Limits::default();
    let mut input = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--max-input-bytes" => limits.max_input_bytes = number(&mut args, &arg)?,
            "--max-rate-segments" => limits.max_rate_segments = number(&mut args, &arg)?,
            "--max-loss-records" => limits.max_loss_records = number(&mut args, &arg)?,
            "--max-duration-ns" => limits.max_duration_ns = number(&mut args, &arg)? as u64,
            "--max-model-steps" => limits.max_model_steps = number(&mut args, &arg)? as u64,
            "-h" | "--help" => {
                println!("Usage: perf-ring-buffer-analyzer [--max-input-bytes N] [--max-rate-segments N] [--max-loss-records N] [--max-duration-ns N] [--max-model-steps N] [FILE]\nReads a version-1 JSON capture manifest and writes one JSON analysis.");
                return Ok(());
            }
            value if value.starts_with('-') => return Err(format!("unknown option {value}")),
            value if input.is_none() => input = Some(value.to_owned()),
            value => return Err(format!("unexpected argument {value}")),
        }
    }
    let reader: Box<dyn io::Read> = match input {
        Some(path) => Box::new(BufReader::new(File::open(path).map_err(|e| e.to_string())?)),
        None => Box::new(io::stdin()),
    };
    let manifest = parse(reader, &limits)?;
    let report = analyze(&manifest, &limits)?;
    serde_json::to_writer(io::stdout().lock(), &report).map_err(|e| e.to_string())?;
    io::stdout()
        .lock()
        .write_all(b"\n")
        .map_err(|e| e.to_string())?;
    Ok(())
}

fn number(args: &mut impl Iterator<Item = String>, option: &str) -> Result<usize, String> {
    args.next()
        .ok_or_else(|| format!("{option} requires a value"))?
        .parse()
        .map_err(|_| format!("invalid value for {option}"))
}
