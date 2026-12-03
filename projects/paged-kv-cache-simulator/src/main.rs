use clap::Parser;
use paged_kv_cache_simulator::{replay, seeded_workload, Config, Metrics, Sequence, SharingPolicy};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    error::Error,
    fs::File,
    io::{self, BufRead, BufReader, ErrorKind},
    path::{Path, PathBuf},
};

#[derive(Parser)]
#[command(about = "Compare paged KV-cache capacity across block sizes")]
struct Cli {
    #[arg(long)]
    input: Option<PathBuf>,
    #[arg(long, default_value_t = 42)]
    seed: u64,
    #[arg(long, default_value_t = 40)]
    sequences: usize,
    #[arg(long, default_value_t = 256)]
    capacity_blocks: u64,
    #[arg(long, value_delimiter = ',', default_value = "4,8,16,32")]
    block_sizes: Vec<u64>,
    #[arg(long, value_enum, default_value = "compare")]
    sharing: Mode,
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum Mode {
    Disabled,
    Shared,
    Compare,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum WorkloadRecord {
    Config { version: u32, capacity_blocks: u64 },
    Sequence { sequence: Sequence },
}

#[derive(Serialize)]
struct Report {
    #[serde(skip_serializing_if = "Option::is_none")]
    seed: Option<u64>,
    workload_sequences: usize,
    #[serde(flatten)]
    metrics: Metrics,
}

fn invalid_data(message: impl Into<String>) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, message.into())
}

fn read_jsonl(path: &Path) -> Result<(u64, Vec<Sequence>), Box<dyn Error>> {
    let reader = BufReader::new(File::open(path)?);
    let mut capacity_blocks = None;
    let mut workload = Vec::new();
    for (index, line) in reader.lines().enumerate() {
        let line_number = index + 1;
        let line = line.map_err(|error| {
            invalid_data(format!(
                "JSONL line {line_number}: could not read line: {error}"
            ))
        })?;
        if line.trim().is_empty() {
            continue;
        }
        let record = serde_json::from_str::<WorkloadRecord>(&line)
            .map_err(|error| invalid_data(format!("JSONL line {line_number}: {error}")))?;
        match record {
            WorkloadRecord::Config {
                version,
                capacity_blocks: capacity,
            } => {
                if capacity_blocks.is_some() || !workload.is_empty() {
                    return Err(invalid_data(format!(
                        "JSONL line {line_number}: config must be the first record and appear once"
                    ))
                    .into());
                }
                if version != 1 {
                    return Err(invalid_data(format!(
                        "JSONL line {line_number}: unsupported config version {version}"
                    ))
                    .into());
                }
                capacity_blocks = Some(capacity);
            }
            WorkloadRecord::Sequence { sequence } => {
                if capacity_blocks.is_none() {
                    return Err(invalid_data(format!(
                        "JSONL line {line_number}: config must be the first record"
                    ))
                    .into());
                }
                workload.push(sequence);
            }
        }
    }
    let capacity =
        capacity_blocks.ok_or_else(|| invalid_data("JSONL workload has no config record"))?;
    Ok((capacity, workload))
}

fn main() -> Result<(), Box<dyn Error>> {
    let cli = Cli::parse();
    if cli.block_sizes.is_empty() || cli.block_sizes.contains(&0) {
        return Err("block sizes must contain at least one positive value".into());
    }
    let unique_block_sizes: BTreeSet<u64> = cli.block_sizes.iter().copied().collect();
    if unique_block_sizes.len() != cli.block_sizes.len() {
        return Err("block sizes must not contain duplicates".into());
    }

    let (capacity_blocks, workload, seed) = if let Some(path) = cli.input {
        let (capacity, workload) = read_jsonl(&path)?;
        (capacity, workload, None)
    } else {
        (
            cli.capacity_blocks,
            seeded_workload(cli.seed, cli.sequences),
            Some(cli.seed),
        )
    };

    let policies: &[SharingPolicy] = match cli.sharing {
        Mode::Disabled => &[SharingPolicy::Disabled],
        Mode::Shared => &[SharingPolicy::ExactPrefix],
        Mode::Compare => &[SharingPolicy::Disabled, SharingPolicy::ExactPrefix],
    };
    for block_tokens in cli.block_sizes {
        for sharing in policies {
            let metrics = replay(
                &Config {
                    version: 1,
                    capacity_blocks,
                    block_tokens,
                    sharing: *sharing,
                },
                workload.clone(),
            )?;
            println!(
                "{}",
                serde_json::to_string(&Report {
                    seed,
                    workload_sequences: workload.len(),
                    metrics,
                })?
            );
        }
    }
    Ok(())
}
