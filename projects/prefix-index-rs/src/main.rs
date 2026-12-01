use clap::{Parser, Subcommand};
use prefix_index_rs::{build_file, BuildOptions, DuplicatePolicy, Index};
use serde::Serialize;
use std::{fs::File, io::{BufRead, BufReader}, path::PathBuf, time::Instant};

#[derive(Parser)]
#[command(about = "Build and query a memory-mapped prefix index")]
struct Cli { #[command(subcommand)] command: Command }
#[derive(Subcommand)]
enum Command {
    Build { #[arg(long)] input: PathBuf, #[arg(long)] output: PathBuf, #[arg(long)] lowercase: bool, #[arg(long, default_value = "merge")] duplicates: String, #[arg(long, default_value_t = 1 << 20)] max_line_bytes: usize },
    Inspect { #[arg(long)] index: PathBuf },
    Query { #[arg(long)] index: PathBuf, #[arg(long)] prefix: String, #[arg(long, default_value_t = 20)] limit: usize, #[arg(long, default_value_t = 1000)] max_terms: usize },
    Bench { #[arg(long, default_value_t = 100_000)] terms: usize, #[arg(long, default_value_t = 10_000)] queries: usize, #[arg(long, default_value_t = 8)] limit: usize },
}

fn read_records(path: &PathBuf, max_line_bytes: usize) -> Result<Vec<(String, u64)>, Box<dyn std::error::Error>> {
    let mut records = Vec::new();
    for line in BufReader::new(File::open(path)?).split(b'\n') {
        let bytes = line?; if bytes.len() > max_line_bytes { return Err(format!("input line exceeds {max_line_bytes} bytes").into()); }
        if bytes.is_empty() { continue; }
        let record: (String, u64) = serde_json::from_slice(&bytes)?; records.push(record);
    }
    Ok(records)
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Build { input, output, lowercase, duplicates, max_line_bytes } => {
            let policy = match duplicates.as_str() { "merge" => DuplicatePolicy::Merge, "reject" => DuplicatePolicy::Reject, _ => return Err("duplicates must be merge or reject".into()) };
            let records = read_records(&input, max_line_bytes)?;
            build_file(&output, records.iter().map(|(term, id)| (term, *id)), &BuildOptions { lowercase, duplicates: policy })?;
            let index = Index::open(output)?; println!("{}", serde_json::to_string(index.info())?);
        }
        Command::Inspect { index } => println!("{}", serde_json::to_string(Index::open(index)?.info())?),
        Command::Query { index, prefix, limit, max_terms } => {
            let hits = Index::open(index)?.query(&prefix, limit, max_terms)?; println!("{}", serde_json::to_string(&hits)?);
        }
        Command::Bench { terms, queries, limit } => benchmark(terms, queries, limit)?,
    }
    Ok(())
}

#[derive(Serialize)]
struct BenchOutput { terms: usize, queries: usize, limit: usize, elapsed_ns: u128, queries_per_second: f64, hits: usize }
fn benchmark(term_count: usize, query_count: usize, limit: usize) -> Result<(), Box<dyn std::error::Error>> {
    let records = (0..term_count).map(|number| (format!("term-{number:010}"), number as u64)).collect::<Vec<_>>();
    let bytes = prefix_index_rs::build(records.iter().map(|(term, id)| (term, *id)), &BuildOptions::default())?;
    let path = std::env::temp_dir().join(format!("prefix-index-bench-{}.idx", std::process::id())); std::fs::write(&path, bytes)?;
    let index = Index::open(&path)?; let start = Instant::now(); let mut hits = 0;
    for query in 0..query_count { let prefix = format!("term-{:04}", query % 10_000); hits += index.query(&prefix, limit, term_count)?.len(); }
    let elapsed_ns = start.elapsed().as_nanos(); let _ = std::fs::remove_file(path);
    let qps = if elapsed_ns == 0 { 0.0 } else { query_count as f64 * 1_000_000_000.0 / elapsed_ns as f64 };
    println!("{}", serde_json::to_string(&BenchOutput { terms: term_count, queries: query_count, limit, elapsed_ns, queries_per_second: qps, hits })?); Ok(())
}
