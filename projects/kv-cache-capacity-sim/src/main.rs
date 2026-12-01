use clap::Parser;
use kv_cache_capacity_sim::{replay, Block, Config, Device, EvictionPolicy, FreePolicy, Head, Layer, Request, Workload};
use std::{fs, path::PathBuf};

#[derive(Parser)]
#[command(about = "Deterministic paged KV-cache capacity simulator")]
struct Cli {
    /// Read one JSON configuration line followed by request JSONL records.
    #[arg(long)] input: Option<PathBuf>,
    /// Seed for synthetic workload generation.
    #[arg(long, default_value_t = 42)] seed: u64,
    /// Number of generated requests.
    #[arg(long, default_value_t = 40)] requests: usize,
}

fn generated(seed: u64, count: usize) -> Vec<Request> {
    let mut state = seed;
    let mut requests = Vec::with_capacity(count);
    for index in 0..count {
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        let prompt = 16 + (state >> 32) % 180;
        state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        requests.push(Request {
            id: format!("r{index:06}"), arrival: index as u64 * 3,
            prompt_tokens: prompt, generation_tokens: 32 + (state >> 32) % 128,
            tokens_per_tick: 1 + (state >> 32) % 8, lifetime: 20 + (state >> 32) % 60,
        });
    }
    requests
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let default_config = Config {
        device: Device { capacity_bytes: 256 * 1024 * 1024, reserved_bytes: 0 },
        layers: Layer { count: 32 }, head: Head { kv_heads: 8, dimension: 128, bytes_per_element: 2 },
        block: Block { tokens: 16 }, free_policy: FreePolicy::SmallestFit, eviction: EvictionPolicy::Oldest,
    };
    let (config, requests) = if let Some(path) = cli.input {
        let contents = fs::read_to_string(path)?;
        let mut lines = contents.lines().filter(|line| !line.trim().is_empty());
        let first = lines.next().ok_or("input JSONL is empty")?;
        if let Ok(workload) = serde_json::from_str::<Workload>(first) {
            (workload.config, workload.requests)
        } else {
            let config: Config = serde_json::from_str(first)?;
            let requests = lines.map(serde_json::from_str).collect::<Result<Vec<Request>, _>>()?;
            (config, requests)
        }
    } else { (default_config, generated(cli.seed, cli.requests)) };
    println!("{}", serde_json::to_string(&replay(&config, requests)?)?);
    Ok(())
}
