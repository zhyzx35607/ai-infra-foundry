use clap::{Parser, Subcommand};
use kv_cache_quantization_planner::{
    estimate, ErrorProxyConfig, Hardware, Input, Precision, Report, Workload,
};
use serde::Serialize;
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

#[derive(Serialize)]
struct SweepOutput {
    seed: u64,
    summary: SweepSummary,
    cases: Vec<Report>,
}

#[derive(Serialize)]
struct SweepSummary {
    case_count: usize,
    fitting_cases: usize,
    allocated_cache_bytes_min: u64,
    allocated_cache_bytes_max: u64,
    normalized_mse_proxy_min: f64,
    normalized_mse_proxy_max: f64,
}

struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    const fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut value = self.state;
        value = (value ^ (value >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        value = (value ^ (value >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        value ^ (value >> 31)
    }

    fn below(&mut self, upper_exclusive: u64) -> u64 {
        self.next_u64() % upper_exclusive
    }
}

fn read_input(path: Option<PathBuf>) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    if let Some(path) = path {
        Ok(fs::read(path)?)
    } else {
        use std::io::Read;
        let mut bytes = Vec::new();
        std::io::stdin().read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}

fn emit<T: Serialize>(value: &T) -> Result<(), Box<dyn std::error::Error>> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn sample_workload(rng: &mut SplitMix64) -> Workload {
    let layers = 8 + rng.below(73);
    let batch = 1 + rng.below(16);
    let sequence = 128 + rng.below(8_065);
    let kv_heads = match rng.below(6) {
        0 => 1,
        1 => 2,
        2 => 4,
        3 => 8,
        4 => 16,
        _ => 32,
    };
    let head_dim = match rng.below(7) {
        0 => 64,
        1 => 80,
        2 => 96,
        3 => 128,
        4 => 160,
        5 => 192,
        _ => 256,
    };
    let precision = match rng.below(5) {
        0 => Precision::Fp32,
        1 => Precision::Fp16,
        2 => Precision::Bf16,
        3 => Precision::Int8,
        _ => Precision::Int4,
    };
    let block_tokens = match rng.below(4) {
        0 => 8,
        1 => 16,
        2 => 32,
        _ => 64,
    };
    let quant_group_size = match rng.below(4) {
        0 => 32,
        1 => 64,
        2 => 128,
        _ => 256,
    };

    Workload {
        layers,
        batch,
        sequence,
        kv_heads,
        head_dim,
        precision,
        block_tokens,
        quant_group_size,
    }
}

fn sample_input(rng: &mut SplitMix64) -> Input {
    let gibibyte = 1_u64 << 30;
    let capacity_gib = match rng.below(5) {
        0 => 8,
        1 => 16,
        2 => 24,
        3 => 40,
        _ => 80,
    };
    let reserved_gib = rng.below(5);

    Input {
        workload: sample_workload(rng),
        hardware: Hardware {
            capacity_bytes: capacity_gib * gibibyte,
            reserved_bytes: reserved_gib * gibibyte,
        },
        error_proxy: ErrorProxyConfig::default(),
    }
}

fn summarize(cases: &[Report]) -> SweepSummary {
    let mut fitting_cases = 0;
    let mut allocated_cache_bytes_min = u64::MAX;
    let mut allocated_cache_bytes_max = 0;
    let mut normalized_mse_proxy_min = f64::INFINITY;
    let mut normalized_mse_proxy_max = f64::NEG_INFINITY;

    for report in cases {
        fitting_cases += usize::from(report.fits);
        allocated_cache_bytes_min = allocated_cache_bytes_min.min(report.allocated_cache_bytes);
        allocated_cache_bytes_max = allocated_cache_bytes_max.max(report.allocated_cache_bytes);
        normalized_mse_proxy_min = normalized_mse_proxy_min.min(report.normalized_mse_proxy);
        normalized_mse_proxy_max = normalized_mse_proxy_max.max(report.normalized_mse_proxy);
    }

    SweepSummary {
        case_count: cases.len(),
        fitting_cases,
        allocated_cache_bytes_min,
        allocated_cache_bytes_max,
        normalized_mse_proxy_min,
        normalized_mse_proxy_max,
    }
}

fn run_sweep(seed: u64, case_count: usize) -> Result<SweepOutput, Box<dyn std::error::Error>> {
    if !(1..=100_000).contains(&case_count) {
        return Err("cases must be in 1..=100000".into());
    }

    let mut rng = SplitMix64::new(seed);
    let mut cases = Vec::with_capacity(case_count);
    for _ in 0..case_count {
        cases.push(estimate(&sample_input(&mut rng))?);
    }

    Ok(SweepOutput {
        seed,
        summary: summarize(&cases),
        cases,
    })
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Estimate { input } => {
            let input: Input = serde_json::from_slice(&read_input(input)?)?;
            emit(&estimate(&input)?)?;
        }
        Command::Sweep { seed, cases } => emit(&run_sweep(seed, cases)?)?,
    }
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
