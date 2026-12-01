use clap::{Parser, Subcommand, ValueEnum};
use prefix_kv_cache::{Admission, Metrics, Policy, PrefixCache};
use serde::Serialize;
use std::fs;
use std::path::PathBuf;

#[derive(Parser)]
#[command(about = "Deterministic prefix KV-cache simulator")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Simulate {
        #[arg(long, default_value_t = 7)]
        seed: u64,
        #[arg(long, default_value_t = 1000)]
        requests: usize,
        #[arg(long, default_value_t = 64)]
        capacity_blocks: usize,
        #[arg(long, value_enum, default_value_t = PolicyArg::Lru)]
        policy: PolicyArg,
        #[arg(long)]
        trace: Option<PathBuf>,
    },
    Benchmark {
        #[arg(long, default_value_t = 7)]
        seed: u64,
        #[arg(long, default_value_t = 10000)]
        requests: usize,
        #[arg(long, default_value_t = 64)]
        capacity_blocks: usize,
        #[arg(long, default_value_t = 0.75)]
        prefix_reuse: f64,
        #[arg(long, default_value_t = 12)]
        families: u32,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum PolicyArg {
    Lru,
    CostAware,
}

impl From<PolicyArg> for Policy {
    fn from(policy: PolicyArg) -> Self {
        match policy {
            PolicyArg::Lru => Policy::Lru,
            PolicyArg::CostAware => Policy::CostAware,
        }
    }
}

#[derive(serde::Deserialize)]
struct TraceRequest {
    tokens: Vec<u32>,
    #[serde(default)]
    blocks: Option<usize>,
    #[serde(default)]
    cost: Option<u64>,
}

#[derive(Serialize)]
struct BenchmarkReport {
    seed: u64,
    requests: usize,
    capacity_blocks: usize,
    prefix_reuse: f64,
    families: u32,
    lru: Metrics,
    cost_aware: Metrics,
}

fn replay(trace: &[TraceRequest], capacity: usize, policy: Policy) -> Metrics {
    let mut cache = PrefixCache::new(capacity, policy);
    let mut metrics = Metrics::default();
    for request in trace {
        metrics.requests += 1;
        if let Some((hit, lease)) = cache.lookup(&request.tokens) {
            metrics.prefix_hits += 1;
            metrics.saved_tokens += hit as u64;
            cache.release(lease);
        }
        let blocks = request.blocks.unwrap_or_else(|| request.tokens.len().div_ceil(8));
        let cost = request.cost.unwrap_or(request.tokens.len() as u64);
        match cache.insert(&request.tokens, blocks, cost) {
            Admission::Admitted => metrics.admitted += 1,
            Admission::AlreadyPresent => {}
            Admission::RejectedPinned | Admission::RejectedTooLarge => metrics.rejected += 1,
        }
        metrics.evictions = cache.evictions();
        metrics.peak_blocks = metrics.peak_blocks.max(cache.occupied_blocks());
    }
    metrics
}

fn generated_trace(seed: u64, requests: usize, prefix_reuse: f64, families: u32) -> Vec<TraceRequest> {
    let mut state = seed;
    let mut trace = Vec::with_capacity(requests);
    for index in 0..requests {
        state = state.wrapping_mul(6364136223846793005).wrapping_add(1);
        let reuse_draw = (state >> 11) as f64 / ((1u64 << 53) as f64);
        let family = if index > 0 && reuse_draw < prefix_reuse {
            ((state >> 32) as u32) % families
        } else {
            (index as u32).wrapping_add((state >> 32) as u32) % families.max(1)
        };
        let length = 8 + (state as usize % 24);
        let tokens: Vec<u32> = (0..=length).map(|n| family.wrapping_mul(1009).wrapping_add(n as u32)).collect();
        trace.push(TraceRequest { blocks: Some(tokens.len().div_ceil(8)), cost: Some((tokens.len() as u64).saturating_mul(1 + ((state >> 24) % 5))), tokens });
    }
    trace
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Simulate { seed, requests, capacity_blocks, policy, trace } => {
            let metrics = if let Some(path) = trace {
                let contents = fs::read_to_string(path)?;
                let trace: Vec<TraceRequest> = serde_json::from_str(&contents)?;
                replay(&trace, capacity_blocks, policy.into())
            } else {
                prefix_kv_cache::simulate(seed, requests, capacity_blocks, policy.into())
            };
            println!("{}", serde_json::to_string(&metrics)?);
        }
        Command::Benchmark { seed, requests, capacity_blocks, prefix_reuse, families } => {
            anyhow::ensure!(prefix_reuse.is_finite() && (0.0..=1.0).contains(&prefix_reuse), "prefix-reuse must be between 0 and 1");
            let trace = generated_trace(seed, requests, prefix_reuse, families.max(1));
            let report = BenchmarkReport {
                seed,
                requests,
                capacity_blocks,
                prefix_reuse,
                families: families.max(1),
                lru: replay(&trace, capacity_blocks, Policy::Lru),
                cost_aware: replay(&trace, capacity_blocks, Policy::CostAware),
            };
            println!("{}", serde_json::to_string(&report)?);
        }
    }
    Ok(())
}
