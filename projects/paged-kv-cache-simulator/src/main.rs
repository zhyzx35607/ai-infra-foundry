use clap::Parser;
use paged_kv_cache_simulator::{replay, seeded_workload, Config, Sequence, SharingPolicy};
use std::{
    fs::File,
    io::{BufRead, BufReader},
    path::PathBuf,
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

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let (capacity, workload) = if let Some(path) = cli.input {
        let mut lines = BufReader::new(File::open(path)?).lines();
        let first = lines.next().ok_or("empty JSONL workload")??;
        let head: serde_json::Value = serde_json::from_str(&first)?;
        let capacity = head["capacity_blocks"]
            .as_u64()
            .ok_or("config requires capacity_blocks")?;
        if head["type"] != "config" || head["version"] != 1 {
            return Err("first JSONL record must be version-1 config".into());
        }
        let mut workload = Vec::new();
        for line in lines {
            let value: serde_json::Value = serde_json::from_str(&line?)?;
            if value["type"] != "sequence" {
                return Err("expected sequence record".into());
            }
            workload.push(serde_json::from_value::<Sequence>(
                value["sequence"].clone(),
            )?);
        }
        (capacity, workload)
    } else {
        (
            cli.capacity_blocks,
            seeded_workload(cli.seed, cli.sequences),
        )
    };
    let policies: &[SharingPolicy] = match cli.sharing {
        Mode::Disabled => &[SharingPolicy::Disabled],
        Mode::Shared => &[SharingPolicy::ExactPrefix],
        Mode::Compare => &[SharingPolicy::Disabled, SharingPolicy::ExactPrefix],
    };
    for block in cli.block_sizes {
        for sharing in policies {
            let metrics = replay(
                &Config {
                    version: 1,
                    capacity_blocks: capacity,
                    block_tokens: block,
                    sharing: *sharing,
                },
                workload.clone(),
            )?;
            println!("{}", serde_json::to_string(&metrics)?);
        }
    }
    Ok(())
}
