use kernel_trace_reducer::{analyze_with_unit, Limits};
use std::io::{self, BufReader};

fn main() {
    if let Err(message) = run() {
        eprintln!("kernel-trace-reducer: {message}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut limits = Limits::default();
    let mut scale = 1.0;
    let mut input = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--max-record-bytes" => limits.max_record_bytes = parse(&mut args, &arg)?,
            "--max-events" => limits.max_events = parse(&mut args, &arg)?,
            "--max-nesting" => limits.max_nesting = parse(&mut args, &arg)?,
            "--max-diagnostics" => limits.max_diagnostics = parse(&mut args, &arg)?,
            "--timestamp-unit" => {
                scale = match args.next().as_deref() {
                    Some("ns") => 0.001,
                    Some("us") => 1.0,
                    Some("ms") => 1000.0,
                    Some("s") => 1_000_000.0,
                    _ => return Err("--timestamp-unit expects ns, us, ms, or s".into()),
                }
            }
            "-h" | "--help" => {
                println!("Usage: kernel-trace-reducer [--max-record-bytes N] [--max-events N] [--max-nesting N] [--max-diagnostics N] [--timestamp-unit ns|us|ms|s] [FILE]\nReads Chrome Trace Event JSONL from FILE or stdin and emits one JSON report.");
                return Ok(());
            }
            value if value.starts_with('-') => return Err(format!("unknown option {value}")),
            value if input.is_none() => input = Some(value.to_owned()),
            value => return Err(format!("unexpected argument {value}")),
        }
    }
    let reader: Box<dyn io::BufRead> = if let Some(path) = input {
        Box::new(BufReader::new(
            std::fs::File::open(path).map_err(|e| e.to_string())?,
        ))
    } else {
        Box::new(BufReader::new(io::stdin()))
    };
    let report = analyze_with_unit(reader, &limits, scale);
    serde_json::to_writer(io::stdout().lock(), &report).map_err(|e| e.to_string())?;
    println!();
    Ok(())
}

fn parse(args: &mut impl Iterator<Item = String>, option: &str) -> Result<usize, String> {
    args.next()
        .ok_or_else(|| format!("{option} requires a value"))?
        .parse()
        .map_err(|_| format!("invalid value for {option}"))
}
