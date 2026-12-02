use std::io::{self, BufRead, BufReader};
use vector_clock_analyzer::{Analyzer, AnalyzerConfig, Event};

const MAX_LINE_BYTES: usize = 1024 * 1024;

fn main() {
    if let Err(error) = run() {
        eprintln!("vector-clock-analyzer: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), String> {
    let mut config = AnalyzerConfig::default();
    let mut input_path = None;
    let mut args = std::env::args().skip(1);
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--max-events" => config.max_events = parse_limit(&mut args, &argument)?,
            "--max-members" => config.max_members = parse_limit(&mut args, &argument)?,
            "--max-pairs" => config.max_pairs = parse_limit(&mut args, &argument)?,
            "-h" | "--help" => {
                println!("Usage: vector-clock-analyzer [--max-events N] [--max-members N] [--max-pairs N] [FILE]\nReads event JSONL from FILE or stdin. Each line contains id and clock with epoch, sorted members, and counters. Maximum line size is 1 MiB.");
                return Ok(());
            }
            value if value.starts_with('-') => return Err(format!("unknown option {value}")),
            value if input_path.is_none() => input_path = Some(value.to_owned()),
            value => return Err(format!("unexpected argument {value}")),
        }
    }

    let reader: Box<dyn BufRead> = if let Some(path) = input_path {
        Box::new(BufReader::new(
            std::fs::File::open(path).map_err(|error| error.to_string())?,
        ))
    } else {
        Box::new(BufReader::new(io::stdin()))
    };
    let events = read_events(reader)?;
    let report = Analyzer::new(config)
        .analyze(&events)
        .map_err(|error| error.to_string())?;
    serde_json::to_writer(io::stdout().lock(), &report).map_err(|error| error.to_string())?;
    println!();
    Ok(())
}

fn read_events(mut reader: Box<dyn BufRead>) -> Result<Vec<Event>, String> {
    let mut events = Vec::new();
    let mut line = Vec::new();
    let mut line_number = 0;
    loop {
        line.clear();
        let mut ended_by_newline = false;
        let mut reached_eof = false;
        loop {
            let available = reader.fill_buf().map_err(|error| error.to_string())?;
            if available.is_empty() {
                reached_eof = true;
                break;
            }
            let newline = available.iter().position(|byte| *byte == b'\n');
            let bytes_to_copy = newline.unwrap_or(available.len());
            if line.len() + bytes_to_copy > MAX_LINE_BYTES {
                return Err(format!(
                    "JSONL line {} exceeds {MAX_LINE_BYTES} bytes",
                    line_number + 1
                ));
            }
            line.extend_from_slice(&available[..bytes_to_copy]);
            let consumed = bytes_to_copy + usize::from(newline.is_some());
            reader.consume(consumed);
            if newline.is_some() {
                ended_by_newline = true;
                break;
            }
        }
        if reached_eof && line.is_empty() {
            break;
        }
        line_number += 1;
        if line.last() == Some(&b'\r') {
            line.pop();
        }
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let event = serde_json::from_slice(&line)
            .map_err(|error| format!("invalid JSONL event on line {line_number}: {error}"))?;
        events.push(event);
        if reached_eof && !ended_by_newline {
            break;
        }
    }
    Ok(events)
}

fn parse_limit(args: &mut impl Iterator<Item = String>, option: &str) -> Result<usize, String> {
    args.next()
        .ok_or_else(|| format!("{option} requires a value"))?
        .parse()
        .map_err(|_| format!("invalid value for {option}"))
}
