use clap::{Parser, Subcommand};
use rpc_load_shedding_sim::{
    compare, jsonl_trace, seeded_scenario, Policy, Scenario, WorkloadConfig,
};
use std::fs::File;
use std::io::{BufReader, Write};

#[derive(Parser)]
#[command(about = "Seeded discrete-event RPC load-shedding simulator")]
struct Args {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Compare {
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[arg(long, default_value_t = 1000)]
        requests: usize,
        #[arg(long, default_value_t = 4)]
        workers: usize,
        #[arg(long, default_value_t = 32)]
        queue_capacity: usize,
        #[arg(long, default_value_t = 3)]
        arrival_rate: u64,
        #[arg(long, default_value_t = 2)]
        service_min: u64,
        #[arg(long, default_value_t = 8)]
        service_max: u64,
        #[arg(long, default_value_t = 10)]
        deadline_after: u64,
        /// Write per-policy event JSONL traces to this file.
        #[arg(long)]
        trace: Option<String>,
        /// Write per-policy request outcomes as JSONL to this file.
        #[arg(long)]
        outcomes: Option<String>,
        /// Run one policy; omit to compare all three.
        #[arg(long, value_enum)]
        policy: Option<PolicyArg>,
        /// Read a complete scenario JSON file instead of generating one.
        #[arg(long)]
        scenario: Option<String>,
    },
}
#[derive(Clone, Copy, clap::ValueEnum)]
enum PolicyArg {
    Fifo,
    EarliestDeadlineFirst,
    DeadlineAware,
}
impl From<PolicyArg> for Policy {
    fn from(p: PolicyArg) -> Self {
        match p {
            PolicyArg::Fifo => Self::Fifo,
            PolicyArg::EarliestDeadlineFirst => Self::EarliestDeadlineFirst,
            PolicyArg::DeadlineAware => Self::DeadlineAware,
        }
    }
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Args {
        command:
            Command::Compare {
                seed,
                requests,
                workers,
                queue_capacity,
                arrival_rate,
                service_min,
                service_max,
                deadline_after,
                trace,
                outcomes,
                policy,
                scenario,
            },
    } = Args::parse();
    let input = if let Some(path) = scenario {
        serde_json::from_reader(BufReader::new(File::open(path)?))?
    } else {
        seeded_scenario(WorkloadConfig {
            seed,
            count: requests,
            workers,
            queue_capacity,
            arrival_rate,
            service_min,
            service_max,
            deadline_after,
        })?
    };
    let scenario: Scenario = input;
    let results = if let Some(policy) = policy {
        vec![rpc_load_shedding_sim::simulate(&scenario, policy.into())?]
    } else {
        compare(&scenario)?
    };
    let mut trace_file = trace.map(File::create).transpose()?;
    let mut outcomes_file = outcomes.map(File::create).transpose()?;
    for result in &results {
        println!("{}", serde_json::to_string(&result.summary)?);
        if let Some(file) = outcomes_file.as_mut() {
            for outcome in &result.outcomes {
                writeln!(
                    file,
                    "{}",
                    serde_json::json!({"policy":result.summary.policy,"outcome":outcome})
                )?;
            }
        }
        if let Some(file) = trace_file.as_mut() {
            for line in jsonl_trace(result)? {
                writeln!(
                    file,
                    "{}",
                    serde_json::json!({"policy":result.summary.policy,"event":serde_json::from_str::<serde_json::Value>(&line)?})
                )?;
            }
        }
    }
    Ok(())
}
