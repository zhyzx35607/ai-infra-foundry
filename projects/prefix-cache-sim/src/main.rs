use clap::{Parser, ValueEnum};
use prefix_cache_sim::{replay, write_report, Config, Policy, TenantMode};
use std::{
    fs::File,
    io::{self, BufReader},
};

#[derive(Debug, Clone, Copy, ValueEnum)]
enum PolicyArg {
    Lru,
    SegmentedLru,
}
#[derive(Debug, Clone, Copy, ValueEnum)]
enum TenantArg {
    Isolated,
    Shared,
}

#[derive(Debug, Parser)]
#[command(about = "Replay versioned prompt-token traces against a bounded prefix-block cache")]
struct Args {
    /// Input JSONL trace. Use - for stdin.
    trace: String,
    #[arg(long, default_value_t = 16)]
    block_size: usize,
    #[arg(long, default_value_t = 1024)]
    capacity_blocks: usize,
    #[arg(long, value_enum, default_value_t = PolicyArg::Lru)]
    policy: PolicyArg,
    #[arg(long, value_enum, default_value_t = TenantArg::Isolated)]
    tenant_mode: TenantArg,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let input: Box<dyn io::BufRead> = if args.trace == "-" {
        Box::new(BufReader::new(io::stdin()))
    } else {
        Box::new(BufReader::new(File::open(args.trace)?))
    };
    let config = Config {
        block_size: args.block_size,
        capacity_blocks: args.capacity_blocks,
        policy: match args.policy {
            PolicyArg::Lru => Policy::Lru,
            PolicyArg::SegmentedLru => Policy::SegmentedLru,
        },
        tenant_mode: match args.tenant_mode {
            TenantArg::Isolated => TenantMode::Isolated,
            TenantArg::Shared => TenantMode::Shared,
        },
    };
    let report = replay(input, config)?;
    write_report(io::stdout().lock(), &report)?;
    Ok(())
}
