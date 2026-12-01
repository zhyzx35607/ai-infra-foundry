use clap::{Parser, Subcommand, ValueEnum};
use gpu_memory_trace_sim::{generate, replay, Strategy, Trace};
use std::{
    fs,
    io::{self, Write},
};
#[derive(Parser)]
#[command(about = "Replay deterministic GPU tensor allocation traces")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Replay {
        trace: String,
        #[arg(long, value_enum, default_value = "first-fit")]
        strategy: StrategyArg,
        #[arg(long,default_value_t=1<<30)]
        capacity: u64,
        #[arg(long, default_value_t = 256)]
        block_size: u64,
    },
    Generate {
        output: String,
        #[arg(long, default_value_t = 1)]
        seed: u64,
        #[arg(long, default_value_t = 1000)]
        count: usize,
        #[arg(long, default_value_t = 1024)]
        min_size: u64,
        #[arg(long,default_value_t=1<<20)]
        max_size: u64,
        #[arg(long, default_value_t = 20)]
        max_lifetime: usize,
    },
}
#[derive(Clone, Copy, ValueEnum)]
enum StrategyArg {
    FirstFit,
    BestFit,
    FixedBlock,
}
impl From<StrategyArg> for Strategy {
    fn from(s: StrategyArg) -> Self {
        match s {
            StrategyArg::FirstFit => Self::FirstFit,
            StrategyArg::BestFit => Self::BestFit,
            StrategyArg::FixedBlock => Self::FixedBlock,
        }
    }
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Replay {
            trace,
            strategy,
            capacity,
            block_size,
        } => {
            let t: Trace = serde_json::from_slice(&fs::read(trace)?)?;
            let report = replay(&t, strategy.into(), capacity, block_size)?;
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Command::Generate {
            output,
            seed,
            count,
            min_size,
            max_size,
            max_lifetime,
        } => {
            if min_size == 0 || max_size < min_size {
                return Err("size range must satisfy 0 < min <= max".into());
            }
            let t = generate(seed, count, min_size, max_size, max_lifetime);
            let data = serde_json::to_vec_pretty(&t)?;
            if output == "-" {
                io::stdout().write_all(&data)?;
            } else {
                fs::write(output, data)?;
            }
        }
    }
    Ok(())
}
