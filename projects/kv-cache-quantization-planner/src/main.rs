use clap::{Parser, Subcommand};
use kv_cache_quantization_planner::{estimate, Hardware, Input, Precision, Workload};
use std::{fs, path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(about = "Estimate KV-cache storage and quantization error proxies")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Estimate {
        #[arg(long)]
        input: Option<PathBuf>,
    },
    Sweep {
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[arg(long, default_value_t = 100)]
        cases: usize,
    },
}
fn read(path: Option<PathBuf>) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    if let Some(p) = path {
        Ok(fs::read(p)?)
    } else {
        use std::io::Read;
        let mut b = Vec::new();
        std::io::stdin().read_to_end(&mut b)?;
        Ok(b)
    }
}
fn emit<T: serde::Serialize>(v: &T) -> Result<(), Box<dyn std::error::Error>> {
    println!("{}", serde_json::to_string_pretty(v)?);
    Ok(())
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Estimate { input } => {
            let i: Input = serde_json::from_slice(&read(input)?)?;
            emit(&estimate(&i)?)?;
        }
        Command::Sweep { seed, cases } => {
            if cases == 0 || cases > 100_000 {
                return Err("cases must be in 1..=100000".into());
            }
            let mut rng = seed;
            let mut rows = Vec::with_capacity(cases);
            for index in 0..cases {
                rng = rng
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                let sequence = 128 + (rng % 8192);
                let precision = match (rng >> 16) % 5 {
                    0 => Precision::Fp32,
                    1 => Precision::Fp16,
                    2 => Precision::Bf16,
                    3 => Precision::Int8,
                    _ => Precision::Int4,
                };
                let i = Input {
                    workload: Workload {
                        layers: 32,
                        batch: 1 + (rng >> 24) % 16,
                        sequence,
                        kv_heads: 8,
                        head_dim: 128,
                        precision,
                        block_tokens: 16,
                        quant_group_size: 64,
                    },
                    hardware: Hardware {
                        capacity_bytes: 1 << 40,
                        reserved_bytes: 0,
                    },
                };
                rows.push(estimate(&i)?);
                let _ = index;
            }
            emit(&serde_json::json!({"seed":seed,"cases":rows}))?;
        }
    }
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
