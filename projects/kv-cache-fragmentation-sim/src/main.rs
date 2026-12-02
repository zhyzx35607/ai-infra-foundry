use clap::Parser;
use kv_cache_fragmentation_sim::{replay, seeded_requests, Config, Policy, Record};
use std::{
    fs::File,
    io::{BufRead, BufReader},
    path::PathBuf,
};

#[derive(Parser)]
#[command(about = "Deterministic KV-cache fragmentation trace simulator")]
struct Cli {
    #[arg(long)]
    input: Option<PathBuf>,
    #[arg(long, default_value_t = 42)]
    seed: u64,
    #[arg(long, default_value_t = 40)]
    requests: usize,
    #[arg(long, default_value_t = 16)]
    capacity: u64,
    #[arg(long, default_value_t = 4)]
    block: u64,
    #[arg(long, value_enum, default_value = "compare")]
    policy: CliPolicy,
}

#[derive(Clone, Copy, Debug, clap::ValueEnum)]
enum CliPolicy {
    Contiguous,
    Paged,
    Compare,
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let (capacity, block, requests) = if let Some(path) = cli.input {
        let mut lines = BufReader::new(File::open(path)?)
            .lines()
            .enumerate()
            .filter_map(|(index, line)| match line {
                Ok(line) if line.trim().is_empty() => None,
                Ok(line) => Some(Ok((index + 1, line))),
                Err(error) => Some(Err(error)),
            });
        let (line, first) = lines.next().ok_or("input JSONL is empty")??;
        let Record::Config {
            version,
            capacity_tokens,
            block_tokens,
        } = serde_json::from_str(&first).map_err(|error| format!("line {line}: {error}"))?
        else {
            return Err(format!("line {line}: expected config record").into());
        };
        if version != 1 {
            return Err(format!("line {line}: unsupported trace version {version}").into());
        }
        let mut requests = Vec::new();
        for record in lines {
            let (line, json) = record?;
            let Record::Request(request) =
                serde_json::from_str(&json).map_err(|error| format!("line {line}: {error}"))?
            else {
                return Err(format!("line {line}: expected request record").into());
            };
            requests.push(request);
        }
        (capacity_tokens, block_tokens, requests)
    } else {
        (
            cli.capacity,
            cli.block,
            seeded_requests(cli.seed, cli.requests),
        )
    };
    let policies: &[Policy] = match cli.policy {
        CliPolicy::Contiguous => &[Policy::Contiguous],
        CliPolicy::Paged => &[Policy::Paged],
        CliPolicy::Compare => &[Policy::Contiguous, Policy::Paged],
    };
    for policy in policies {
        let metrics = replay(
            &Config {
                version: 1,
                capacity_tokens: capacity,
                block_tokens: block,
                policy: *policy,
            },
            requests.clone(),
        )?;
        println!("{}", serde_json::to_string(&metrics)?);
    }
    Ok(())
}
