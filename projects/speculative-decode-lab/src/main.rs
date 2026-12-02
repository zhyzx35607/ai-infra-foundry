use anyhow::{ensure, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use serde::{Deserialize, Serialize};
use speculative_decode_lab::{simulate, AcceptanceTrace, Config, Metrics, SamplingMode};
use std::fs;
use std::path::PathBuf;

const MAX_INPUT_BYTES: u64 = 1_048_576;
const MAX_REQUESTS: usize = 10_000;

#[derive(Parser)]
#[command(
    name = "specdecode",
    about = "Deterministic speculative decoding simulator"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Simulate {
        #[arg(long)]
        fixture: PathBuf,
    },
    Workload {
        #[arg(long)]
        file: PathBuf,
        #[arg(long, default_value_t = 42)]
        seed: u64,
    },
    Sweep {
        #[arg(long, value_delimiter = ',', default_value = "0.5,0.7,0.9,1.0")]
        acceptance: Vec<f64>,
        #[arg(long, value_delimiter = ',', default_value = "2,4,8")]
        draft_lengths: Vec<usize>,
        #[arg(long, default_value_t = 128)]
        max_tokens: usize,
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[arg(long, value_enum, default_value_t = Format::Jsonl)]
        format: Format,
    },
    Benchmark {
        #[arg(long, default_value_t = 42)]
        seed: u64,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum Format {
    Jsonl,
    Json,
}

#[derive(Deserialize)]
struct Fixture {
    config: Config,
    acceptance: Vec<f64>,
}

#[derive(Deserialize)]
struct Workload {
    requests: Vec<Request>,
    #[serde(default)]
    strategies: Vec<Strategy>,
}

#[derive(Deserialize)]
struct Request {
    id: String,
    max_tokens: usize,
    #[serde(default)]
    arrival_ms: f64,
    acceptance: Vec<f64>,
}

#[derive(Clone, Deserialize)]
struct Strategy {
    name: String,
    draft_length: usize,
    verifier_batch_ms: f64,
    verifier_token_ms: f64,
    draft_token_ms: f64,
}

#[derive(Serialize)]
struct ResultRow {
    acceptance_probability: f64,
    draft_length: usize,
    metrics: Metrics,
}

#[derive(Serialize)]
struct RequestResult {
    id: String,
    strategy: String,
    metrics: Metrics,
    completion_ms: f64,
    latency_ms: f64,
}

#[derive(Serialize)]
struct WorkloadResult {
    strategy: String,
    requests: usize,
    output_tokens: usize,
    target_tokens: usize,
    draft_tokens: usize,
    verifier_calls: usize,
    throughput_tokens_per_second: f64,
    latency_p50_ms: f64,
    latency_p95_ms: f64,
    latency_p99_ms: f64,
    request_results: Vec<RequestResult>,
}

fn run(config: Config, probabilities: Vec<f64>) -> Result<ResultRow> {
    ensure!(
        !probabilities.is_empty(),
        "acceptance distribution must not be empty"
    );
    let acceptance_probability = probabilities.iter().sum::<f64>() / probabilities.len() as f64;
    let draft_length = config.draft_length;
    let metrics = simulate(&config, &AcceptanceTrace { probabilities })?;
    Ok(ResultRow {
        acceptance_probability,
        draft_length,
        metrics,
    })
}

fn read_bounded(path: &PathBuf) -> Result<String> {
    let metadata =
        fs::metadata(path).with_context(|| format!("reading metadata for {}", path.display()))?;
    ensure!(
        metadata.len() <= MAX_INPUT_BYTES,
        "input exceeds 1 MiB limit"
    );
    fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))
}

fn percentile(sorted: &[f64], quantile: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    sorted[((sorted.len() - 1) as f64 * quantile).ceil() as usize]
}

fn workload_result(workload: &Workload, strategy: &Strategy, seed: u64) -> Result<WorkloadResult> {
    ensure!(
        !workload.requests.is_empty() && workload.requests.len() <= MAX_REQUESTS,
        "workload must contain 1 to 10000 requests"
    );
    ensure!(strategy.draft_length > 0, "draft_length must be positive");
    let mut requests = Vec::with_capacity(workload.requests.len());
    for (index, request) in workload.requests.iter().enumerate() {
        ensure!(!request.id.is_empty(), "request id must not be empty");
        ensure!(
            request.max_tokens > 0 && request.max_tokens <= 1_000_000,
            "request max_tokens must be between 1 and 1000000"
        );
        ensure!(
            request.arrival_ms.is_finite() && request.arrival_ms >= 0.0,
            "arrival_ms must be finite and non-negative"
        );
        ensure!(
            !request.acceptance.is_empty()
                && request
                    .acceptance
                    .iter()
                    .all(|p| p.is_finite() && (0.0..=1.0).contains(p)),
            "request acceptance probabilities must be finite values in [0, 1]"
        );
        let config = Config {
            draft_length: strategy.draft_length,
            acceptance_probability: 0.0,
            verifier_batch_ms: strategy.verifier_batch_ms,
            verifier_token_ms: strategy.verifier_token_ms,
            draft_token_ms: strategy.draft_token_ms,
            sampling: SamplingMode::Stochastic,
            max_tokens: request.max_tokens,
            seed: seed.wrapping_add(index as u64),
        };
        let metrics = simulate(
            &config,
            &AcceptanceTrace {
                probabilities: request.acceptance.clone(),
            },
        )?;
        let completion_ms = request.arrival_ms + metrics.modeled_latency_ms;
        requests.push(RequestResult {
            id: request.id.clone(),
            strategy: strategy.name.clone(),
            metrics,
            completion_ms,
            latency_ms: completion_ms - request.arrival_ms,
        });
    }
    requests.sort_by(|left, right| {
        left.completion_ms
            .total_cmp(&right.completion_ms)
            .then_with(|| left.id.cmp(&right.id))
    });
    let mut latencies: Vec<f64> = requests.iter().map(|result| result.latency_ms).collect();
    latencies.sort_by(f64::total_cmp);
    let output_tokens = requests
        .iter()
        .map(|result| result.metrics.emitted_tokens)
        .sum();
    let target_tokens = requests
        .iter()
        .map(|result| result.metrics.target_tokens)
        .sum();
    let draft_tokens = requests
        .iter()
        .map(|result| result.metrics.proposed_draft_tokens)
        .sum();
    let verifier_calls = requests
        .iter()
        .map(|result| result.metrics.verifier_calls)
        .sum();
    let start_ms = workload
        .requests
        .iter()
        .map(|request| request.arrival_ms)
        .fold(f64::INFINITY, f64::min);
    let makespan = requests
        .last()
        .map_or(0.0, |result| result.completion_ms - start_ms);
    Ok(WorkloadResult {
        strategy: strategy.name.clone(),
        requests: requests.len(),
        output_tokens,
        target_tokens,
        draft_tokens,
        verifier_calls,
        throughput_tokens_per_second: if makespan == 0.0 {
            0.0
        } else {
            output_tokens as f64 * 1000.0 / makespan
        },
        latency_p50_ms: percentile(&latencies, 0.50),
        latency_p95_ms: percentile(&latencies, 0.95),
        latency_p99_ms: percentile(&latencies, 0.99),
        request_results: requests,
    })
}

fn main() -> Result<()> {
    match Cli::parse().command {
        Command::Simulate { fixture } => {
            let fixture: Fixture = serde_json::from_str(&read_bounded(&fixture)?)?;
            println!(
                "{}",
                serde_json::to_string(&run(fixture.config, fixture.acceptance)?)?
            );
        }
        Command::Workload { file, seed } => {
            let content = read_bounded(&file)?;
            let workload: Workload = serde_json::from_str(&content)?;
            let strategies = if workload.strategies.is_empty() {
                vec![Strategy {
                    name: "default".into(),
                    draft_length: 4,
                    verifier_batch_ms: 2.0,
                    verifier_token_ms: 1.0,
                    draft_token_ms: 0.1,
                }]
            } else {
                workload.strategies.clone()
            };
            ensure!(
                strategies.len() <= 100,
                "at most 100 strategies are allowed"
            );
            for strategy in strategies {
                println!(
                    "{}",
                    serde_json::to_string(&workload_result(&workload, &strategy, seed)?)?
                );
            }
        }
        Command::Sweep {
            acceptance,
            draft_lengths,
            max_tokens,
            seed,
            format,
        } => {
            ensure!(
                max_tokens > 0 && max_tokens <= 1_000_000,
                "max_tokens must be between 1 and 1000000"
            );
            let mut rows = Vec::new();
            for probability in acceptance {
                for draft_length in &draft_lengths {
                    rows.push(run(
                        Config {
                            draft_length: *draft_length,
                            acceptance_probability: probability,
                            verifier_batch_ms: 2.0,
                            verifier_token_ms: 1.0,
                            draft_token_ms: 0.1,
                            sampling: SamplingMode::Stochastic,
                            max_tokens,
                            seed,
                        },
                        vec![probability],
                    )?);
                }
            }
            match format {
                Format::Jsonl => {
                    for row in rows {
                        println!("{}", serde_json::to_string(&row)?);
                    }
                }
                Format::Json => println!("{}", serde_json::to_string(&rows)?),
            }
        }
        Command::Benchmark { seed } => {
            let mut workload = Workload {
                requests: (0..32)
                    .map(|index| Request {
                        id: format!("req-{index:02}"),
                        max_tokens: 64 + index % 5 * 8,
                        arrival_ms: (index % 8) as f64 * 3.0,
                        acceptance: vec![0.55 + (index % 4) as f64 * 0.1, 0.8, 0.9],
                    })
                    .collect(),
                strategies: Vec::new(),
            };
            workload.strategies = [1, 2, 4, 8, 16]
                .into_iter()
                .map(|draft_length| Strategy {
                    name: if draft_length == 1 {
                        "sequential".into()
                    } else {
                        format!("speculative-{draft_length}")
                    },
                    draft_length,
                    verifier_batch_ms: 2.0,
                    verifier_token_ms: 1.0,
                    draft_token_ms: 0.1,
                })
                .collect();
            for strategy in workload.strategies.clone() {
                println!(
                    "{}",
                    serde_json::to_string(&workload_result(&workload, &strategy, seed)?)?
                );
            }
        }
    }
    Ok(())
}
