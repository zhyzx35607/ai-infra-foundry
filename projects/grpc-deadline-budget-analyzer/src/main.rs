use grpc_deadline_budget_analyzer::{analyze_jsonl, Analysis, Finding, Limits, Summary};
use serde::Serialize;
use std::env;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Write};
use std::path::PathBuf;
use std::process::ExitCode;

struct Args {
    input: Option<PathBuf>,
    limits: Limits,
}

#[derive(Serialize)]
struct FindingRecord<'a> {
    #[serde(rename = "type")]
    record_type: &'static str,
    #[serde(flatten)]
    finding: &'a Finding,
}

#[derive(Serialize)]
struct SummaryRecord<'a> {
    #[serde(rename = "type")]
    record_type: &'static str,
    #[serde(flatten)]
    summary: &'a Summary,
}

fn usage() -> &'static str {
    "Usage: grpc-deadline-budget-analyzer [--input FILE|-] [--max-line-bytes N] \\
     [--max-traces N] [--max-total-events N] [--max-events-per-trace N] \\
     [--max-calls-per-trace N] [--max-depth N] [--max-fanout N]\n\
     Reads call events as JSONL and writes finding records followed by a summary record."
}

fn parse_args() -> Result<Option<Args>, String> {
    let mut args = Args {
        input: None,
        limits: Limits::default(),
    };
    let mut iter = env::args().skip(1);
    while let Some(arg) = iter.next() {
        let value = |iter: &mut std::iter::Skip<std::env::Args>, flag: &str| {
            iter.next()
                .ok_or_else(|| format!("{flag} requires a value"))
        };
        match arg.as_str() {
            "--help" | "-h" => return Ok(None),
            "--input" | "-i" => {
                let value = value(&mut iter, &arg)?;
                args.input = (value != "-").then(|| PathBuf::from(value));
            }
            "--max-line-bytes" => {
                args.limits.max_line_bytes = parse_limit(value(&mut iter, &arg)?, &arg)?;
            }
            "--max-traces" => {
                args.limits.max_traces = parse_limit(value(&mut iter, &arg)?, &arg)?;
            }
            "--max-total-events" => {
                args.limits.max_total_events = parse_limit(value(&mut iter, &arg)?, &arg)?;
            }
            "--max-events-per-trace" => {
                args.limits.max_events_per_trace = parse_limit(value(&mut iter, &arg)?, &arg)?;
            }
            "--max-calls-per-trace" => {
                args.limits.max_calls_per_trace = parse_limit(value(&mut iter, &arg)?, &arg)?;
            }
            "--max-depth" => {
                args.limits.max_depth = parse_limit(value(&mut iter, &arg)?, &arg)?;
            }
            "--max-fanout" => {
                args.limits.max_fanout = parse_limit(value(&mut iter, &arg)?, &arg)?;
            }
            other => return Err(format!("unknown argument {other}\n{}", usage())),
        }
    }
    Ok(Some(args))
}

fn parse_limit(value: String, flag: &str) -> Result<usize, String> {
    let parsed = value
        .parse::<usize>()
        .map_err(|_| format!("{flag} requires a positive integer"))?;
    if parsed == 0 {
        return Err(format!("{flag} requires a positive integer"));
    }
    Ok(parsed)
}

fn write_analysis<W: Write>(mut output: W, analysis: &Analysis) -> Result<(), String> {
    for finding in &analysis.findings {
        let record = FindingRecord {
            record_type: "finding",
            finding,
        };
        serde_json::to_writer(&mut output, &record)
            .map_err(|error| format!("cannot serialize finding: {error}"))?;
        writeln!(output).map_err(|error| format!("cannot write finding: {error}"))?;
    }
    let record = SummaryRecord {
        record_type: "summary",
        summary: &analysis.summary,
    };
    serde_json::to_writer(&mut output, &record)
        .map_err(|error| format!("cannot serialize summary: {error}"))?;
    writeln!(output).map_err(|error| format!("cannot write summary: {error}"))?;
    output
        .flush()
        .map_err(|error| format!("cannot flush output: {error}"))
}

fn run() -> Result<(), String> {
    let Some(args) = parse_args()? else {
        println!("{}", usage());
        return Ok(());
    };
    let analysis = if let Some(path) = args.input {
        let file = File::open(&path)
            .map_err(|error| format!("cannot open {}: {error}", path.display()))?;
        analyze_jsonl(BufReader::new(file), args.limits)?
    } else {
        analyze_jsonl(io::stdin().lock(), args.limits)?
    };
    write_analysis(BufWriter::new(io::stdout().lock()), &analysis)
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(2)
        }
    }
}
