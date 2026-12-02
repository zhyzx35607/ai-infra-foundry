use llm_batch_scheduler::{simulate, Policy, ServiceProfile};
use std::env;
use std::process::ExitCode;

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 || args[1] != "benchmark" {
        return Err("usage: llm-batch-scheduler benchmark [--seed N] [--requests N] [--policy earliest_deadline|priority|best_fit]".into());
    }
    let mut seed = 7u64;
    let mut requests = 1_000usize;
    let mut policy = Policy::EarliestDeadline;
    let mut i = 2;
    while i < args.len() {
        if i + 1 >= args.len() {
            return Err(format!("missing value for {}", args[i]).into());
        }
        match args[i].as_str() {
            "--seed" => seed = args[i + 1].parse()?,
            "--requests" => requests = args[i + 1].parse()?,
            "--policy" => {
                policy = match args[i + 1].as_str() {
                    "earliest_deadline" => Policy::EarliestDeadline,
                    "priority" => Policy::Priority,
                    "best_fit" => Policy::BestFit,
                    other => return Err(format!("unknown policy {other}").into()),
                }
            }
            other => return Err(format!("unknown argument {other}").into()),
        }
        i += 2;
    }
    let profile = ServiceProfile {
        max_batch_tokens: 4_096,
        max_sequences: 16,
        max_request_tokens: 2_048,
        prefill_tokens_per_ms: 256,
        decode_tokens_per_ms: 64,
        launch_overhead_ms: 2,
    };
    println!(
        "{}",
        serde_json::to_string(&simulate(seed, requests, &profile, policy)?)?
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
