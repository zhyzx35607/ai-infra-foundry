use anyhow::Context;
use clap::{Parser, Subcommand};
use retry_budget::{compare, seeded_scenario, Comparison, Policy, RequestTrace};
use std::{
    fs,
    io::{self, BufRead, Write},
    path::PathBuf,
};

#[derive(Parser)]
#[command(about = "Compare deadline-aware retries and hedged requests")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Run a reproducible generated scenario.
    Scenario {
        #[arg(long, default_value_t = 7)]
        seed: u64,
        #[arg(long, default_value_t = 1000)]
        requests: usize,
        #[arg(long, default_value_t = 0.5)]
        deadline_seconds: f64,
        #[arg(long, default_value_t = 3)]
        max_attempts: usize,
        #[arg(long, default_value_t = 3)]
        request_budget: usize,
        #[arg(long, default_value_t = 100000)]
        total_budget: usize,
        #[arg(long, default_value_t = 2)]
        max_concurrent_hedges: usize,
        #[arg(long, default_value_t = 0.04)]
        hedge_delay_seconds: f64,
        #[arg(long, default_value_t = 1)]
        jitter_seed: u64,
    },
    /// Read JSONL RequestTrace values and compare both strategies.
    Run {
        #[arg(short, long)]
        input: Option<PathBuf>,
        #[arg(long, default_value = "policy.json")]
        policy: PathBuf,
    },
}

fn read_requests(path: Option<PathBuf>) -> anyhow::Result<Vec<RequestTrace>> {
    let content = if let Some(path) = path {
        fs::read_to_string(path)?
    } else {
        let mut content = String::new();
        for line in io::stdin().lock().lines() {
            content.push_str(&line?);
            content.push('\n');
        }
        content
    };
    content
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).context("parse request JSONL"))
        .collect()
}

fn print_report(comparison: &Comparison) -> anyhow::Result<()> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    writeln!(out, "strategy,success_rate,p50_seconds,p95_seconds,p99_seconds,attempts,amplification,deadline_exhaustions,budget_denials,cancelled")?;
    for (name, m) in [("retry", &comparison.retry), ("hedge", &comparison.hedge)] {
        writeln!(
            out,
            "{name},{:.4},{:.6},{:.6},{:.6},{},{:.4},{},{},{}",
            m.success_rate,
            m.p50_seconds,
            m.p95_seconds,
            m.p99_seconds,
            m.attempts,
            m.attempt_amplification,
            m.deadline_exhaustions,
            m.budget_denials,
            m.cancelled_attempts
        )?;
    }
    Ok(())
}

fn main() -> anyhow::Result<()> {
    match Cli::parse().command {
        Command::Scenario {
            seed,
            requests,
            deadline_seconds,
            max_attempts,
            request_budget,
            total_budget,
            max_concurrent_hedges,
            hedge_delay_seconds,
            jitter_seed,
        } => {
            let policy = Policy {
                deadline_seconds,
                max_attempts,
                request_budget,
                total_budget,
                max_concurrent_hedges,
                hedge_delay_seconds,
                jitter_seed,
                ..Policy::default()
            };
            print_report(&compare(&policy, &seeded_scenario(seed, requests))?)?;
        }
        Command::Run { input, policy } => {
            let policy: Policy = serde_json::from_str(&fs::read_to_string(policy)?)?;
            print_report(&compare(&policy, &read_requests(input)?)?)?;
        }
    }
    Ok(())
}
