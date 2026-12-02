use otel_baggage_auditor::{analyze, parse_events, Policy};
use std::{
    env,
    fs::File,
    io::{self, BufReader},
    path::PathBuf,
    process,
};

const DEFAULT_MAX_LINE_BYTES: usize = 64 * 1024;
const DEFAULT_MAX_EVENTS: usize = 1_000_000;

fn usage() -> &'static str {
    "usage: otel-baggage-auditor FILE.jsonl [--policy FILE.json] [--max-line-bytes N] [--max-events N]"
}

fn value(args: &mut impl Iterator<Item = String>, option: &str) -> Result<String, String> {
    args.next()
        .ok_or_else(|| format!("{option} requires a value"))
}

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut input = None;
    let mut policy_path = None;
    let mut max_line_bytes = DEFAULT_MAX_LINE_BYTES;
    let mut max_events = DEFAULT_MAX_EVENTS;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--policy" => policy_path = Some(PathBuf::from(value(&mut args, "--policy")?)),
            "--max-line-bytes" => {
                max_line_bytes = value(&mut args, "--max-line-bytes")?
                    .parse()
                    .map_err(|_| "--max-line-bytes must be a positive integer".to_owned())?;
                if max_line_bytes == 0 {
                    return Err("--max-line-bytes must be a positive integer".into());
                }
            }
            "--max-events" => {
                max_events = value(&mut args, "--max-events")?
                    .parse()
                    .map_err(|_| "--max-events must be a positive integer".to_owned())?;
                if max_events == 0 {
                    return Err("--max-events must be a positive integer".into());
                }
            }
            "-h" | "--help" => {
                println!("{}", usage());
                return Ok(());
            }
            _ if arg.starts_with('-') => return Err(format!("unknown option: {arg}\n{}", usage())),
            _ if input.is_none() => input = Some(PathBuf::from(arg)),
            _ => return Err(format!("unexpected argument: {arg}\n{}", usage())),
        }
    }

    let input = input.ok_or_else(|| usage().to_owned())?;
    let policy = if let Some(path) = policy_path {
        let bytes = std::fs::read(&path)
            .map_err(|e| format!("cannot read policy {}: {e}", path.display()))?;
        serde_json::from_slice::<Policy>(&bytes)
            .map_err(|e| format!("invalid policy {}: {e}", path.display()))?
    } else {
        Policy::default()
    };

    let file = File::open(&input).map_err(|e| format!("cannot open {}: {e}", input.display()))?;
    let events = parse_events(BufReader::new(file), max_line_bytes, max_events)
        .map_err(|e| format!("cannot parse {}: {e}", input.display()))?;
    let report = analyze(&events, &policy);
    let stdout = io::stdout();
    serde_json::to_writer_pretty(stdout.lock(), &report)
        .map_err(|e| format!("cannot write report: {e}"))?;
    println!();
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        process::exit(2);
    }
}
