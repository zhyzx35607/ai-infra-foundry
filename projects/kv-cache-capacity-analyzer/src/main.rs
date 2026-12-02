use kv_cache_capacity_analyzer::{analyze, PolicyResult, Scenario};
use std::{
    env, fs,
    io::{self, Read},
    process,
};

const MAX_INPUT_BYTES: usize = 32 * 1024 * 1024;

fn summary(policy: &PolicyResult) -> String {
    format!(
        "{}: peak={}/{} bytes, concurrency={}/{}, fragmentation={} bytes, shortfall={} bytes",
        policy.policy,
        policy.peak_reserved_bytes,
        policy.available_bytes,
        policy.maximum_admissible_concurrency,
        policy.admitted_requests + policy.rejected_requests,
        policy.fragmentation_bytes,
        policy.capacity_shortfall_bytes
    )
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let mut as_summary = false;
    let first = args.next();
    let path = if first.as_deref() == Some("--summary") {
        as_summary = true;
        args.next()
    } else {
        first
    };
    if args.next().is_some() {
        return Err("usage: kv-cache-capacity-analyzer [--summary] [scenario.json]".into());
    }
    let input = if let Some(path) = path {
        fs::read(path)?
    } else {
        let mut bytes = Vec::new();
        io::stdin()
            .take((MAX_INPUT_BYTES + 1) as u64)
            .read_to_end(&mut bytes)?;
        bytes
    };
    if input.len() > MAX_INPUT_BYTES {
        return Err("scenario exceeds 32 MiB input limit".into());
    }
    let scenario: Scenario = serde_json::from_slice(&input)?;
    let report = analyze(&scenario)?;
    if as_summary {
        println!(
            "model={} bytes_per_token={} requests={} available_bytes={}",
            report.model.name,
            report.model.bytes_per_token,
            report.workload.request_count,
            report.workload.available_bytes
        );
        for policy in &report.policies {
            println!("{}", summary(policy));
        }
    } else {
        println!("{}", serde_json::to_string(&report)?);
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("error: {error}");
        process::exit(2);
    }
}
