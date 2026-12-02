use anyhow::{Context, Result};
use clap::Parser;
use inference_slo_attributor::{analyze, parse_line, Limits};
use std::io::{self, BufRead};

#[derive(Parser)]
#[command(about="Reconstruct inference request latency and attribute phase contributions from trace-event JSONL")]
struct Args {
    #[arg(long, default_value_t=1_000_000_000)] objective_ns:u64,
    #[arg(long, default_value_t=64*1024)] max_line_bytes:usize,
    #[arg(long, default_value_t=100_000)] max_requests:usize,
    #[arg(long, default_value_t=10_000)] max_events_per_request:usize,
    #[arg(long, default_value_t=10_000_000)] max_input_lines:usize,
}
fn run()->Result<()> {
    let args=Args::parse(); let limits=Limits{max_line_bytes:args.max_line_bytes,max_requests:args.max_requests,max_events_per_request:args.max_events_per_request};
    let mut events=Vec::new();
    for (i,line) in io::stdin().lock().lines().enumerate() {
        if i>=args.max_input_lines { anyhow::bail!("input line limit exceeded"); }
        let line=line.with_context(||format!("reading JSONL line {}",i+1))?;
        if line.trim().is_empty(){continue;}
        events.push(parse_line(&line,limits.max_line_bytes));
    }
    let report=analyze(events,args.objective_ns,&limits);
    println!("{}",serde_json::to_string(&report)?);
    Ok(())
}
fn main()->anyhow::Result<()> { run() }
