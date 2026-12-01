use clap::{Parser, Subcommand, ValueEnum};
use serde_json::{json, Value};
use std::{path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(
    name = "kv-cache-planner",
    about = "Replay KV-cache placement and eviction workloads"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Replay an input JSON document from a file or stdin.
    Plan {
        #[arg(long)]
        input: Option<PathBuf>,
    },
    /// Build and replay a reproducible synthetic workload.
    Generate {
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[arg(long, default_value_t = 32)]
        requests: usize,
        #[arg(long, default_value_t = 2)]
        devices: usize,
        #[arg(long, default_value_t = 8 * 1024 * 1024 * 1024_u64)]
        capacity_bytes: u64,
        #[arg(long, default_value_t = 32)]
        layers: u64,
        #[arg(long, default_value_t = 8)]
        kv_heads: u64,
        #[arg(long, default_value_t = 128)]
        head_dim: u64,
        #[arg(long, default_value_t = 16)]
        block_tokens: u64,
        #[arg(long, value_enum, default_value_t = Allocation::Paged)]
        allocation: Allocation,
        #[arg(long, value_enum, default_value_t = Eviction::Lru)]
        eviction: Eviction,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Allocation {
    Contiguous,
    Paged,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum Eviction {
    Reject,
    Lru,
    Shortest,
}

impl Allocation {
    fn as_str(self) -> &'static str {
        match self {
            Self::Contiguous => "contiguous",
            Self::Paged => "paged",
        }
    }
}

impl Eviction {
    fn as_str(self) -> &'static str {
        match self {
            Self::Reject => "reject",
            Self::Lru => "lru",
            Self::Shortest => "shortest",
        }
    }
}

fn read(path: Option<PathBuf>) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    if let Some(path) = path {
        Ok(std::fs::read(path)?)
    } else {
        use std::io::Read;
        let mut bytes = Vec::new();
        std::io::stdin().read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}

fn random(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut value = *state;
    value = (value ^ (value >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    value = (value ^ (value >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    value ^ (value >> 31)
}

#[allow(clippy::too_many_arguments)]
fn generate(
    seed: u64,
    count: usize,
    device_count: usize,
    capacity: u64,
    layers: u64,
    kv_heads: u64,
    head_dim: u64,
    block_tokens: u64,
    allocation: Allocation,
    eviction: Eviction,
) -> Value {
    let mut state = seed;
    let devices: Vec<Value> = (0..device_count)
        .map(|index| {
            json!({
                "id": format!("gpu{index}"), "capacity_bytes": capacity,
                "reserved_bytes": capacity / 10
            })
        })
        .collect();
    let requests: Vec<Value> = (0..count)
        .map(|index| {
            let arrival = u64::try_from(index).unwrap_or(u64::MAX).saturating_mul(10);
            let prompt_tokens = 64 + random(&mut state) % 1985;
            let generation_tokens = 16 + random(&mut state) % 1009;
            let duration = 20 + random(&mut state) % 181;
            json!({
                "id": format!("req{index:05}"), "arrival_time": arrival,
                "duration": duration, "prompt_tokens": prompt_tokens,
                "generation_tokens": generation_tokens
            })
        })
        .collect();
    json!({
        "schema_version": 1,
        "model": {"layers": layers, "kv_heads": kv_heads, "head_dim": head_dim},
        "precision": "fp16",
        "allocator": {"kind": allocation.as_str(), "block_tokens": block_tokens},
        "eviction": {"kind": eviction.as_str()},
        "devices": devices,
        "requests": requests
    })
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let bytes = match cli.command {
        Command::Plan { input } => read(input)?,
        Command::Generate {
            seed,
            requests,
            devices,
            capacity_bytes,
            layers,
            kv_heads,
            head_dim,
            block_tokens,
            allocation,
            eviction,
        } => serde_json::to_vec(&generate(
            seed,
            requests,
            devices,
            capacity_bytes,
            layers,
            kv_heads,
            head_dim,
            block_tokens,
            allocation,
            eviction,
        ))?,
    };
    let report = kv_cache_planner::run_json(&bytes)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}
