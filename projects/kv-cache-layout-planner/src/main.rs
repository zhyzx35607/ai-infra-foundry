use clap::{Parser, Subcommand};
use kv_cache_layout_planner::{parse_input, plan, Device, Input, Model, Precision, Request};
use std::{path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(
    name = "kv-cache-layout-planner",
    about = "Plan KV-cache admission and device placement"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Plan {
        #[arg(long)]
        input: Option<PathBuf>,
    },
    Generate {
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[arg(long, default_value_t = 24)]
        requests: usize,
        #[arg(long, default_value_t = 2)]
        devices: usize,
        #[arg(long, default_value_t=4*1024*1024*1024)]
        capacity_bytes: u64,
        #[arg(long, default_value_t = 2)]
        layers: u64,
        #[arg(long, default_value_t = 8)]
        kv_heads: u64,
        #[arg(long, default_value_t = 128)]
        head_dim: u64,
        #[arg(long, default_value_t = 16)]
        block_tokens: u64,
    },
}
fn read(path: Option<PathBuf>) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    if let Some(p) = path {
        Ok(std::fs::read(p)?)
    } else {
        use std::io::Read;
        let mut b = Vec::new();
        std::io::stdin().read_to_end(&mut b)?;
        Ok(b)
    }
}
fn random(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}
#[derive(Clone, Copy)]
struct GeneratorConfig {
    seed: u64,
    count: usize,
    device_count: usize,
    capacity: u64,
    layers: u64,
    kv_heads: u64,
    head_dim: u64,
    block: u64,
}
fn generated(config: GeneratorConfig) -> Input {
    let GeneratorConfig {
        seed,
        count,
        device_count,
        capacity,
        layers,
        kv_heads,
        head_dim,
        block,
    } = config;
    let mut state = seed;
    let devices = (0..device_count)
        .map(|n| Device {
            id: format!("gpu{n}"),
            capacity_bytes: capacity,
            reserved_bytes: capacity / 10,
        })
        .collect();
    let requests = (0..count)
        .map(|n| Request {
            id: format!("req{n:05}"),
            prompt_tokens: 32 + random(&mut state) % 1985,
            generation_tokens: 16 + random(&mut state) % 1009,
        })
        .collect();
    Input {
        schema_version: 1,
        model: Model {
            layers,
            kv_heads,
            head_dim,
        },
        precision: Precision::Fp16,
        block_tokens: block,
        allocator_overhead_bytes_per_block: 64,
        devices,
        requests,
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let input = match cli.command {
        Command::Plan { input } => parse_input(&read(input)?)?,
        Command::Generate {
            seed,
            requests,
            devices,
            capacity_bytes,
            layers,
            kv_heads,
            head_dim,
            block_tokens,
        } => generated(GeneratorConfig {
            seed,
            count: requests,
            device_count: devices,
            capacity: capacity_bytes,
            layers,
            kv_heads,
            head_dim,
            block: block_tokens,
        }),
    };
    let report = plan(&input)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}
