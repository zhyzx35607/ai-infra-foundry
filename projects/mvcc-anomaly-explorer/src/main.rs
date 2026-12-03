use mvcc_anomaly_explorer::{
    analyze_with_bounds, parse_jsonl, DEFAULT_MAX_BYTES, DEFAULT_MAX_SCHEDULES,
};
use std::io::{self, Read};
use std::{fs, process};

fn run() -> Result<(), String> {
    let mut max_bytes = DEFAULT_MAX_BYTES;
    let mut max_schedules = DEFAULT_MAX_SCHEDULES;
    let mut input_path = None;
    let mut arguments = std::env::args().skip(1);

    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "--max-bytes" => {
                max_bytes = arguments
                    .next()
                    .ok_or("--max-bytes requires a number")?
                    .parse()
                    .map_err(|_| "invalid --max-bytes")?;
            }
            "--max-schedules" => {
                max_schedules = arguments
                    .next()
                    .ok_or("--max-schedules requires a number")?
                    .parse()
                    .map_err(|_| "invalid --max-schedules")?;
            }
            "-h" | "--help" => {
                println!(
                    "usage: mvcc-anomaly-explorer [--max-bytes N] [--max-schedules N] INPUT.jsonl\n\
                     Use - for stdin. One deterministic JSON analysis is emitted per input schedule."
                );
                return Ok(());
            }
            value if input_path.is_none() => input_path = Some(value.to_owned()),
            _ => return Err("unexpected argument".into()),
        }
    }

    let input_path = input_path
        .ok_or("usage: mvcc-anomaly-explorer [--max-bytes N] [--max-schedules N] INPUT.jsonl")?;
    let input = read_bounded(&input_path, max_bytes)?;
    let schedules = parse_jsonl(&input, max_bytes, max_schedules)?;
    let schedules_examined = schedules.len();
    for schedule in &schedules {
        let analysis = analyze_with_bounds(schedule, schedules_examined, max_schedules)?;
        let line = serde_json::to_string(&analysis).map_err(|error| error.to_string())?;
        println!("{line}");
    }
    Ok(())
}

fn read_bounded(path: &str, max_bytes: usize) -> Result<String, String> {
    let read_limit = u64::try_from(max_bytes.saturating_add(1)).unwrap_or(u64::MAX);
    let mut bytes = Vec::new();
    if path == "-" {
        io::stdin()
            .take(read_limit)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("cannot read stdin: {error}"))?;
    } else {
        fs::File::open(path)
            .map_err(|error| format!("cannot open {path}: {error}"))?
            .take(read_limit)
            .read_to_end(&mut bytes)
            .map_err(|error| format!("cannot read {path}: {error}"))?;
    }

    if bytes.len() > max_bytes {
        return Err(format!("input exceeds {max_bytes} bytes"));
    }
    String::from_utf8(bytes).map_err(|error| format!("input is not UTF-8: {error}"))
}

fn main() {
    if let Err(error) = run() {
        eprintln!("{error}");
        process::exit(2);
    }
}
