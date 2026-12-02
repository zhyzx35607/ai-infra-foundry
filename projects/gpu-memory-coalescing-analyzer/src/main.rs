use clap::{Parser, Subcommand, ValueEnum};
use gpu_memory_coalescing_analyzer::{analyze, synthetic, AccessPolicy, Config, Pattern, Trace};
use std::{
    fs,
    io::{self, BufRead, Write},
};

#[derive(Parser)]
#[command(about = "Estimate GPU global-memory sector transactions from lane traces")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    Analyze {
        trace: String,
        #[arg(long, default_value_t = 32)]
        warp_width: u32,
        #[arg(long, default_value_t = 32)]
        sector_size: u32,
    },
    Synthetic {
        pattern: PatternArg,
        #[arg(long, default_value_t = 32)]
        warp_width: u32,
        #[arg(long, default_value_t = 32)]
        sector_size: u32,
        #[arg(long, default_value_t = 4)]
        width: u32,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum PatternArg {
    Contiguous,
    Strided,
    Misaligned,
    Gather,
}

impl From<PatternArg> for Pattern {
    fn from(value: PatternArg) -> Self {
        match value {
            PatternArg::Contiguous => Self::Contiguous,
            PatternArg::Strided => Self::Strided,
            PatternArg::Misaligned => Self::Misaligned,
            PatternArg::Gather => Self::Gather,
        }
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config_for = |warp_width, sector_size| Config {
        warp_width,
        sector_size,
        policy: AccessPolicy::PerInstruction,
    };
    let Some(command) = Cli::parse().command else {
        for (line_number, line) in io::stdin().lock().lines().enumerate() {
            let line = line?;
            let workload: gpu_memory_coalescing_analyzer::legacy::Workload =
                serde_json::from_str(&line).map_err(|error| {
                    format!("invalid JSON on line {}: {error}", line_number + 1)
                })?;
            println!("{}", serde_json::to_string(&workload.analyze()?)?);
        }
        return Ok(());
    };
    let (trace, config) = match command {
        Command::Analyze {
            trace,
            warp_width,
            sector_size,
        } => (
            serde_json::from_slice::<Trace>(&fs::read(trace)?)?,
            config_for(warp_width, sector_size),
        ),
        Command::Synthetic {
            pattern,
            warp_width,
            sector_size,
            width,
        } => (
            synthetic(pattern.into(), warp_width, width),
            config_for(warp_width, sector_size),
        ),
    };
    let report = analyze(&trace, config)?;
    let output = serde_json::to_vec_pretty(&report)?;
    io::stdout().write_all(&output)?;
    Ok(())
}
