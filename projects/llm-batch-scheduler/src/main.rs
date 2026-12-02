use llm_batch_scheduler::{simulate, Policy, ServiceProfile};
use std::{env, process::ExitCode};
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<String> = env::args().collect();
    if a.len() < 2 || a[1] != "benchmark" {
        return Err("usage: llm-batch-scheduler benchmark [--seed N] [--requests N] [--policy fifo|shortest_remaining_work|deadline_aware]".into());
    }
    let (mut seed, mut count, mut policy) = (7, 1000, Policy::DeadlineAware);
    let mut i = 2;
    while i < a.len() {
        if i + 1 >= a.len() {
            return Err(format!("missing value for {}", a[i]).into());
        }
        match a[i].as_str() {
            "--seed" => seed = a[i + 1].parse()?,
            "--requests" => count = a[i + 1].parse()?,
            "--policy" => {
                policy = match a[i + 1].as_str() {
                    "fifo" => Policy::Fifo,
                    "shortest_remaining_work" => Policy::ShortestRemainingWork,
                    "deadline_aware" => Policy::DeadlineAware,
                    x => return Err(format!("unknown policy {x}").into()),
                }
            }
            x => return Err(format!("unknown argument {x}").into()),
        }
        i += 2
    }
    let profile = ServiceProfile {
        max_batch_tokens: 4096,
        max_sequences: 16,
        max_request_tokens: 2048,
        prefill_tokens_per_ms: 256,
        decode_tokens_per_ms: 64,
        launch_overhead_ms: 2,
        kv_tokens: 32768,
    };
    println!(
        "{}",
        serde_json::to_string(&simulate(seed, count, &profile, policy)?)?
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
