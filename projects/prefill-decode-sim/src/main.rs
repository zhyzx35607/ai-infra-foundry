use clap::{Parser, Subcommand};
use prefill_decode_sim::{generate, simulate, Config, Policy, Request};
use std::{
    fs,
    io::{self, BufRead, Write},
    path::PathBuf,
};

#[derive(Parser)]
#[command(about = "Discrete-event prefill/decode capacity simulator")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Generate {
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 100)]
        count: usize,
    },
    Run {
        #[arg(short, long)]
        input: Option<PathBuf>,
        #[arg(long, value_enum, default_value = "separate")]
        policy: PolicyArg,
        #[arg(long, default_value_t = 2)]
        prefill_workers: usize,
        #[arg(long, default_value_t = 4)]
        decode_workers: usize,
        #[arg(long, default_value_t = 128)]
        queue_capacity: usize,
        #[arg(long, default_value_t = 1000.0)]
        prefill_rate: f64,
        #[arg(long, default_value_t = 100.0)]
        decode_rate: f64,
    },
    Sweep {
        #[arg(short, long)]
        input: Option<PathBuf>,
        #[arg(long, default_value_t = 2)]
        prefill_workers: usize,
        #[arg(long, default_value_t = 1000.0)]
        prefill_rate: f64,
        #[arg(long, default_value_t = 100.0)]
        decode_rate: f64,
        #[arg(long, default_value_t = 128)]
        queue_capacity: usize,
    },
}
#[derive(Clone, Copy, clap::ValueEnum)]
enum PolicyArg {
    Shared,
    Separate,
    LoadAware,
}
impl From<PolicyArg> for Policy {
    fn from(p: PolicyArg) -> Self {
        match p {
            PolicyArg::Shared => Self::Shared,
            PolicyArg::Separate => Self::Separate,
            PolicyArg::LoadAware => Self::LoadAware,
        }
    }
}
fn read_input(path: Option<PathBuf>) -> anyhow::Result<Vec<Request>> {
    let source = if let Some(p) = path {
        fs::read_to_string(p)?
    } else {
        let mut s = String::new();
        for line in io::stdin().lock().lines() {
            s.push_str(&line?);
            s.push('\n');
        }
        s
    };
    source
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| Ok(serde_json::from_str(l)?))
        .collect()
}
fn main() -> anyhow::Result<()> {
    let mut out = io::BufWriter::new(io::stdout().lock());
    match Cli::parse().command {
        Command::Generate { seed, count } => {
            for r in generate(seed, count) {
                writeln!(out, "{}", serde_json::to_string(&r)?)?
            }
        }
        Command::Run {
            input,
            policy,
            prefill_workers,
            decode_workers,
            queue_capacity,
            prefill_rate,
            decode_rate,
        } => {
            let cfg = Config {
                policy: policy.into(),
                prefill_workers,
                decode_workers,
                queue_capacity,
                prefill_tokens_per_second: prefill_rate,
                decode_tokens_per_second: decode_rate,
            };
            writeln!(
                out,
                "{}",
                serde_json::to_string(&simulate(read_input(input)?, &cfg)?)?
            )?
        }
        Command::Sweep {
            input,
            prefill_workers,
            prefill_rate,
            decode_rate,
            queue_capacity,
        } => {
            let w = read_input(input)?;
            for policy in [Policy::Shared, Policy::Separate, Policy::LoadAware] {
                for d in [1, 2, 4, 8] {
                    let cfg = Config {
                        policy,
                        prefill_workers,
                        decode_workers: d,
                        queue_capacity,
                        prefill_tokens_per_second: prefill_rate,
                        decode_tokens_per_second: decode_rate,
                    };
                    let m = simulate(w.clone(), &cfg)?;
                    writeln!(
                        out,
                        "{}",
                        serde_json::json!({"policy":policy,"prefill_workers":prefill_workers,"decode_workers":d,"metrics":m})
                    )?;
                }
            }
        }
    }
    Ok(())
}
