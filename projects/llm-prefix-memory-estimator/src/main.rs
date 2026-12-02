use llm_prefix_memory_estimator::{estimate, parse_jsonl, Config};
use std::env;
use std::fs::File;
use std::io::{self, BufReader};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.len() < 2 { return Err("usage: llm-prefix-memory-estimator <workload.jsonl> [bytes-per-token] [layers] [low-reuse-threshold]".into()); }
    let config = Config {
        bytes_per_token: args.get(2).map_or(Ok(1), |value| value.parse())?,
        layers: args.get(3).map_or(Ok(1), |value| value.parse())?,
        low_reuse_threshold: args.get(4).map_or(Ok(0.1), |value| value.parse())?,
    };
    let requests = parse_jsonl(BufReader::new(File::open(&args[1])?), 1_048_576, 100_000, 1_000_000)?;
    let report = estimate(&requests, &config).map_err(io::Error::other)?;
    println!("requests={} weighted_tokens={} unique_trie_nodes={} shared_nodes={} unshared_bytes={} shared_bytes={} savings_bytes={}", report.requests, report.weighted_tokens, report.unique_trie_nodes, report.shared_nodes, report.unshared_bytes, report.shared_bytes, report.savings_bytes);
    println!("top_shared_prefixes:");
    for (prefix, count, savings) in report.top_prefixes { println!("  {:?} weight={} token_reuse={}", prefix, count, savings); }
    println!("low_reuse_segments:");
    for (segment, reuse) in report.low_reuse_segments { println!("  {:?} reuse={:.6}", segment, reuse); }
    Ok(())
}
