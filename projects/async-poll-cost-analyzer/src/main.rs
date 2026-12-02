use async_poll_cost_analyzer::{analyze, Limits};
use std::{
    env,
    fs::File,
    io::{self, Read},
    path::PathBuf,
    process::ExitCode,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let input_path = args.next().ok_or("usage: async-poll-cost-analyzer INPUT [--max-bytes N] [--max-line-bytes N] [--max-events N] [--max-tasks N] [--max-timestamp-ns N]")?;
    let mut limits = Limits::default();
    while let Some(flag) = args.next() {
        let value = args
            .next()
            .ok_or_else(|| format!("missing value for {flag}"))?;
        match flag.as_str() {
            "--max-bytes" => limits.max_bytes = value.parse()?,
            "--max-line-bytes" => limits.max_line_bytes = value.parse()?,
            "--max-events" => limits.max_events = value.parse()?,
            "--max-tasks" => limits.max_tasks = value.parse()?,
            "--max-timestamp-ns" => limits.max_timestamp_ns = value.parse()?,
            _ => return Err(format!("unknown option: {flag}").into()),
        }
    }
    let mut input: Box<dyn Read> = if input_path == "-" {
        Box::new(io::stdin())
    } else {
        Box::new(File::open(PathBuf::from(input_path))?)
    };
    let mut bytes = Vec::new();
    input.read_to_end(&mut bytes)?;
    let report = analyze(bytes.as_slice(), &limits).map_err(io::Error::other)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
