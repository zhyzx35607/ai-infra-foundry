use llm_request_batch_packer::{pack, seeded_workload, BatchCapacity, Strategy};
use serde::Serialize;
use std::{env, process::ExitCode};

#[derive(Serialize)]
struct Comparison {
    seed: u64,
    request_count: usize,
    capacity: BatchCapacity,
    reports: Vec<llm_request_batch_packer::PackReport>,
}

fn parse_value<T: std::str::FromStr>(args: &[String], index: &mut usize) -> Result<T, String> {
    *index += 1;
    args.get(*index)
        .ok_or_else(|| "missing option value".to_string())?
        .parse()
        .map_err(|_| format!("invalid value {}", args[*index]))
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut seed = 42u64;
    let mut count = 100usize;
    let mut max_arrival_ms = 20u64;
    let mut max_tokens = 2048u64;
    let mut max_sequences = 16usize;
    let mut max_queue_delay_ms = 10u64;
    let mut service_ms_per_token = 1u64;
    let mut launch_overhead_ms = 1u64;
    let mut sweep_counts: Option<Vec<usize>> = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--seed" => seed = parse_value(&args, &mut index)?,
            "--count" => count = parse_value(&args, &mut index)?,
            "--max-arrival-ms" => max_arrival_ms = parse_value(&args, &mut index)?,
            "--max-tokens" => max_tokens = parse_value(&args, &mut index)?,
            "--max-sequences" => max_sequences = parse_value(&args, &mut index)?,
            "--max-queue-delay-ms" => max_queue_delay_ms = parse_value(&args, &mut index)?,
            "--service-ms-per-token" => service_ms_per_token = parse_value(&args, &mut index)?,
            "--launch-overhead-ms" => launch_overhead_ms = parse_value(&args, &mut index)?,
            "--sweep-counts" => {
                index += 1;
                let value = args.get(index).ok_or("missing --sweep-counts value")?;
                let counts: Result<Vec<usize>, _> = value.split(',').map(str::parse).collect();
                sweep_counts = Some(counts?);
            }
            "--help" | "-h" => {
                println!("Usage: llm-request-batch-packer [--seed N] [--count N] [--sweep-counts N,N,...] [--max-arrival-ms N] [--max-tokens N] [--max-sequences N] [--max-queue-delay-ms N] [--service-ms-per-token N] [--launch-overhead-ms N]");
                return Ok(());
            }
            option => return Err(format!("unknown option {option}").into()),
        }
        index += 1;
    }

    let capacity = BatchCapacity {
        max_tokens,
        max_sequences,
        max_queue_delay_ms,
        service_ms_per_token,
        launch_overhead_ms,
    };
    let counts = sweep_counts.unwrap_or_else(|| vec![count]);
    let mut comparisons = Vec::with_capacity(counts.len());
    for request_count in counts {
        let requests = seeded_workload(seed, request_count, max_arrival_ms);
        let reports = [Strategy::Greedy, Strategy::BestFit]
            .into_iter()
            .map(|strategy| pack(&requests, &capacity, strategy))
            .collect::<Result<Vec<_>, _>>()?;
        comparisons.push(Comparison {
            seed,
            request_count,
            capacity: capacity.clone(),
            reports,
        });
    }
    if comparisons.len() == 1 {
        println!("{}", serde_json::to_string(&comparisons[0])?);
    } else {
        println!("{}", serde_json::to_string(&comparisons)?);
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
