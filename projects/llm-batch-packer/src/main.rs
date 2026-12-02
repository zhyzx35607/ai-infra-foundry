use llm_batch_packer::{seeded_workload, simulate, ModelCapacity, Policy, Request};
use serde::Serialize;
use std::{
    env,
    fs::File,
    io::{self, BufRead, BufReader},
    process::ExitCode,
};

#[derive(Serialize)]
struct Comparison {
    request_count: usize,
    capacity: ModelCapacity,
    reports: Vec<llm_batch_packer::Metrics>,
}
fn arg<T: std::str::FromStr>(args: &[String], i: &mut usize) -> Result<T, String> {
    *i += 1;
    args.get(*i)
        .ok_or_else(|| "missing option value".to_string())?
        .parse()
        .map_err(|_| format!("invalid value for {}", args[*i - 1]))
}
fn read_jsonl(path: &str) -> Result<Vec<Request>, Box<dyn std::error::Error>> {
    let reader: Box<dyn BufRead> = if path == "-" {
        Box::new(BufReader::new(io::stdin()))
    } else {
        Box::new(BufReader::new(File::open(path)?))
    };
    reader
        .lines()
        .enumerate()
        .filter_map(|(n, line)| match line {
            Ok(s) if s.trim().is_empty() => None,
            Ok(s) => Some(
                serde_json::from_str(&s).map_err(|e| format!("JSONL line {}: {e}", n + 1).into()),
            ),
            Err(e) => Some(Err(e.into())),
        })
        .collect()
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut seed = 42u64;
    let mut count = 100usize;
    let mut max_arrival = 25u64;
    let mut tokens = 4096u64;
    let mut sequences = 8usize;
    let mut queue_delay = 10u64;
    let mut service = 1u64;
    let mut overhead = 1u64;
    let mut input: Option<String> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--seed" => seed = arg(&args, &mut i)?,
            "--count" => count = arg(&args, &mut i)?,
            "--max-arrival-ms" => max_arrival = arg(&args, &mut i)?,
            "--max-tokens" => tokens = arg(&args, &mut i)?,
            "--max-sequences" => sequences = arg(&args, &mut i)?,
            "--max-queue-delay-ms" => queue_delay = arg(&args, &mut i)?,
            "--service-ms-per-token" => service = arg(&args, &mut i)?,
            "--launch-overhead-ms" => overhead = arg(&args, &mut i)?,
            "--input" => {
                i += 1;
                input = Some(args.get(i).ok_or("missing --input path")?.clone());
            }
            "--help" | "-h" => {
                println!("Usage: llm-batch-packer [--input workload.jsonl|-] [--seed N --count N] [--max-arrival-ms N] [--max-tokens N --max-sequences N --max-queue-delay-ms N --service-ms-per-token N --launch-overhead-ms N]");
                return Ok(());
            }
            x => return Err(format!("unknown option {x}").into()),
        }
        i += 1;
    }
    let workload = match input {
        Some(path) => read_jsonl(&path)?,
        None => seeded_workload(seed, count, max_arrival),
    };
    let capacity = ModelCapacity {
        max_batch_tokens: tokens,
        max_sequences: sequences,
        max_queue_delay_ms: queue_delay,
        service_ms_per_token: service,
        launch_overhead_ms: overhead,
    };
    let reports = [Policy::Fifo, Policy::LengthBucket, Policy::DeadlineAware]
        .into_iter()
        .map(|p| simulate(&workload, &capacity, p))
        .collect::<Result<Vec<_>, _>>()?;
    println!(
        "{}",
        serde_json::to_string(&Comparison {
            request_count: workload.len(),
            capacity,
            reports
        })?
    );
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
