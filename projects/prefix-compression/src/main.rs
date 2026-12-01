use clap::{Parser, Subcommand};
use prefix_compression::{
    analyze, read_jsonl, synthetic, DEFAULT_MAX_LINE_BYTES, DEFAULT_MAX_TOKENS,
};
use std::{fs::File, io::BufReader, path::PathBuf};
#[derive(Parser)]
#[command(about = "Analyze shared prompt prefixes and cache cost")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Analyze {
        #[arg(long)]
        trace: PathBuf,
        #[arg(long, default_value_t = 4)]
        bytes_per_token: usize,
        #[arg(long,default_value_t=DEFAULT_MAX_LINE_BYTES)]
        max_line_bytes: usize,
        #[arg(long,default_value_t=DEFAULT_MAX_TOKENS)]
        max_tokens: usize,
    },
    Synthetic {
        #[arg(long, default_value_t = 100)]
        requests: usize,
        #[arg(long, default_value_t = 128)]
        length: usize,
        #[arg(long, default_value_t = 32)]
        shared_prefix: usize,
        #[arg(long, default_value_t = 8)]
        branches: usize,
        #[arg(long, default_value_t = 42)]
        seed: u64,
        #[arg(long, default_value_t = 4)]
        bytes_per_token: usize,
    },
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let (items, bpt) = match cli.command {
        Command::Analyze {
            trace,
            bytes_per_token,
            max_line_bytes,
            max_tokens,
        } => {
            let file = File::open(trace)?;
            (
                read_jsonl(BufReader::new(file), max_line_bytes, max_tokens)?,
                bytes_per_token,
            )
        }
        Command::Synthetic {
            requests,
            length,
            shared_prefix,
            branches,
            seed,
            bytes_per_token,
        } => (
            synthetic(requests, length, shared_prefix, branches, seed),
            bytes_per_token,
        ),
    };
    let report = analyze(&items, bpt);
    println!("{}", serde_json::to_string_pretty(&report)?);
    Ok(())
}
