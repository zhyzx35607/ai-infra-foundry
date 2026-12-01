use clap::Parser;
use corpus_dedup_engine::{deduplicate, Options, ShingleMode};
use std::fs::File;
use std::path::PathBuf;

#[derive(Parser)]
#[command(about = "Streaming exact and near-duplicate JSONL detector")]
struct Args {
    input: PathBuf,
    #[arg(long, default_value = "text")]
    field: String,
    #[arg(long, default_value = "tokens", value_parser = ["tokens", "characters"])]
    shingle: String,
    #[arg(long, default_value_t = 3)]
    shingle_size: usize,
    #[arg(long, default_value_t = 0.8)]
    threshold: f64,
    #[arg(long, default_value_t = 64)]
    hashes: usize,
    #[arg(long, default_value_t = 16)]
    bands: usize,
    #[arg(long, default_value_t = 0)]
    seed: u64,
    #[arg(long, default_value_t = 1_048_576)]
    max_record_bytes: usize,
    #[arg(long, default_value_t = 67_108_864)]
    memory_limit_bytes: usize,
    #[arg(long, default_value_os_t = std::env::temp_dir())]
    temp_dir: PathBuf,
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = Args::parse();
    let input = File::open(args.input)?;
    let options = Options {
        text_field: args.field,
        shingle_mode: if args.shingle == "characters" {
            ShingleMode::Characters
        } else {
            ShingleMode::Tokens
        },
        shingle_size: args.shingle_size,
        min_similarity: args.threshold,
        min_hashes: args.hashes,
        bands: args.bands,
        seed: args.seed,
        max_record_bytes: args.max_record_bytes,
        memory_limit_bytes: args.memory_limit_bytes,
        temp_dir: args.temp_dir,
    };
    let result = deduplicate(input, &options)?;
    println!("input_records={}\nunique_records={}\nduplicate_records={}\ncandidate_pairs={}\npeak_buffered_bytes={}",result.stats.input_records,result.stats.unique_records,result.stats.duplicate_records,result.stats.candidate_pairs,result.stats.peak_buffered_bytes);
    for cluster in result.clusters {
        println!(
            "cluster representative={} members={:?} evidence={:?}",
            cluster.representative_id, cluster.members, cluster.evidence
        );
    }
    Ok(())
}
fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(2)
    }
}
