use anyhow::{Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};
use speculative_decode_lab::{simulate, AcceptanceTrace, Config, Metrics, SamplingMode};
use std::fs;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "specdecode", about = "Deterministic speculative decoding simulator")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Simulate { #[arg(long)] fixture: PathBuf },
    Sweep {
        #[arg(long, value_delimiter = ',', default_value = "0.5,0.7,0.9,1.0")] acceptance: Vec<f64>,
        #[arg(long, value_delimiter = ',', default_value = "2,4,8")] draft_lengths: Vec<usize>,
        #[arg(long, default_value_t = 128)] max_tokens: usize,
        #[arg(long, default_value_t = 42)] seed: u64,
        #[arg(long, value_enum, default_value_t = Format::Jsonl)] format: Format,
    },
    Benchmark { #[arg(long, default_value_t = 42)] seed: u64 },
}

#[derive(Clone, Copy, ValueEnum)]
enum Format { Jsonl, Json }

#[derive(Deserialize)]
struct Fixture {
    config: Config,
    acceptance: Vec<f64>,
}

#[derive(Serialize)]
struct ResultRow {
    acceptance_probability: f64,
    draft_length: usize,
    metrics: Metrics,
}

fn run(config: Config, probabilities: Vec<f64>) -> Result<ResultRow> {
    let acceptance_probability = probabilities.iter().sum::<f64>() / probabilities.len() as f64;
    let draft_length = config.draft_length;
    let metrics = simulate(&config, &AcceptanceTrace { probabilities })?;
    Ok(ResultRow { acceptance_probability, draft_length, metrics })
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Simulate { fixture } => {
            let input = fs::read_to_string(&fixture).with_context(|| format!("reading {}", fixture.display()))?;
            let fixture: Fixture = serde_json::from_str(&input)?;
            println!("{}", serde_json::to_string(&run(fixture.config, fixture.acceptance)?)?);
        }
        Command::Sweep { acceptance, draft_lengths, max_tokens, seed, format } => {
            let mut rows = Vec::new();
            for probability in acceptance {
                for draft_length in &draft_lengths {
                    rows.push(run(Config { draft_length: *draft_length, acceptance_probability: probability, verifier_batch_ms: 2.0, verifier_token_ms: 1.0, draft_token_ms: 0.1, sampling: SamplingMode::Stochastic, max_tokens, seed, }, vec![probability])?);
                }
            }
            match format {
                Format::Jsonl => for row in rows { println!("{}", serde_json::to_string(&row)?); },
                Format::Json => println!("{}", serde_json::to_string(&rows)?),
            }
        }
        Command::Benchmark { seed } => {
            for probability in [0.25, 0.5, 0.75, 0.9, 1.0] {
                for draft_length in [1, 2, 4, 8, 16] {
                    let row = run(Config { draft_length, acceptance_probability: probability, verifier_batch_ms: 2.0, verifier_token_ms: 1.0, draft_token_ms: 0.1, sampling: SamplingMode::Stochastic, max_tokens: 256, seed }, vec![probability])?;
                    println!("{}", serde_json::to_string(&row)?);
                }
            }
        }
    }
    Ok(())
}
