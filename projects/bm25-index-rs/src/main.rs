use bm25_index_rs::{build_jsonl, BuildOptions, Index, Tokenizer};
use clap::{Parser, Subcommand};
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "bm25-index", about = "Segmented disk-backed BM25 retrieval")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    Index {
        #[arg(long)]
        input: PathBuf,
        #[arg(long)]
        index: PathBuf,
        #[arg(long, default_value_t = 1000)]
        segment_docs: usize,
        #[arg(long, default_value_t = 1)]
        min_chars: usize,
        #[arg(long, default_value_t = 128)]
        max_chars: usize,
        #[arg(long, default_value_t = true)]
        lowercase: bool,
    },
    Query {
        #[arg(long)]
        index: PathBuf,
        #[arg(long)]
        query: String,
        #[arg(long, default_value_t = 10)]
        top_k: usize,
        #[arg(long, default_value_t = 1.2)]
        k1: f64,
        #[arg(long, default_value_t = 0.75)]
        b: f64,
    },
    Stats {
        #[arg(long)]
        index: PathBuf,
    },
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Index {
            input,
            index,
            segment_docs,
            min_chars,
            max_chars,
            lowercase,
        } => {
            let options = BuildOptions {
                tokenizer: Tokenizer {
                    lowercase,
                    min_chars,
                    max_chars,
                },
                segment_docs,
            };
            let m = build_jsonl(input, index, &options)?;
            println!("{}", serde_json::to_string_pretty(&m)?);
        }
        Command::Query {
            index,
            query,
            top_k,
            k1,
            b,
        } => {
            let hits = Index::open(index)?.search(&query, top_k, k1, b)?;
            println!("{}", serde_json::to_string_pretty(&hits)?);
        }
        Command::Stats { index } => println!(
            "{}",
            serde_json::to_string_pretty(&Index::open(index)?.stats()?)?
        ),
    }
    Ok(())
}
