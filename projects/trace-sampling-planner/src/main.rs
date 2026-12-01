use anyhow::{Context, Result};
use clap::Parser;
use std::{
    io::{self, BufRead},
    process::ExitCode,
};
use trace_sampling_planner::{plan, Aggregator, Limits, Policy, Span};

#[derive(Parser)]
#[command(about = "Plan deterministic trace retention under a telemetry byte budget")]
struct Args {
    #[arg(long, default_value_t = 1_048_576)]
    budget_bytes: usize,
    #[arg(long, default_value_t = 1000)]
    latency_ms: u64,
    #[arg(long, default_value_t = 10_000)]
    max_traces: usize,
    #[arg(long, default_value_t = 67_108_864)]
    max_bytes: usize,
    #[arg(long, default_value_t = 100_000)]
    max_spans_per_trace: u64,
    #[arg(long, default_value_t = 10_000_000)]
    max_input_lines: usize,
}
fn run() -> Result<()> {
    let args = Args::parse();
    let mut aggregate = Aggregator::new(Limits {
        max_traces: args.max_traces,
        max_bytes: args.max_bytes,
        max_spans_per_trace: args.max_spans_per_trace,
    });
    let stdin = io::stdin();
    for (line_no, line) in stdin.lock().lines().enumerate() {
        if line_no >= args.max_input_lines {
            anyhow::bail!("input line limit exceeded");
        }
        let line = line.with_context(|| format!("reading JSONL line {}", line_no + 1))?;
        if line.trim().is_empty() {
            continue;
        }
        let span: Span = serde_json::from_str(&line)
            .with_context(|| format!("parsing JSONL line {}", line_no + 1))?;
        if !aggregate.push(span) {
            anyhow::bail!(
                "aggregation capacity exceeded at JSONL line {}",
                line_no + 1
            );
        }
    }
    let summaries = aggregate.finish();
    let report = plan(
        &summaries,
        &Policy {
            budget_bytes: args.budget_bytes,
            latency_threshold_ms: args.latency_ms,
            ..Policy::default()
        },
    );
    println!("{}", serde_json::to_string(&report)?);
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error:#}");
            ExitCode::FAILURE
        }
    }
}
