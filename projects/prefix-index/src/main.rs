use clap::{Parser, Subcommand};
use prefix_index::{Artifact, PrefixIndex};
use serde::{Deserialize, Serialize};
use std::{fs::File, io::{BufRead, BufReader}, path::PathBuf, time::Instant};
#[derive(Parser)]
#[command(about = "Bounded token-prefix metadata index")]
struct Cli { #[command(subcommand)] command: Command }
#[derive(Subcommand)]
enum Command {
    Replay { #[arg(long)] trace: PathBuf, #[arg(long, default_value_t = 1_048_576)] budget: usize },
    Bench { #[arg(long, default_value_t = 5000)] corpus: usize, #[arg(long, default_value_t = 256)] sharing: usize, #[arg(long, default_value_t = 64)] query_len: usize, #[arg(long, default_value_t = 100)] queries: usize, #[arg(long, default_value_t = 16_777_216)] budget: usize },
}
#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum Record { Insert { tokens: Vec<u32>, artifact: Artifact }, Request { tokens: Vec<u32> }, Invalidate { tokens: Vec<u32> } }
#[derive(Serialize)]
struct ReplaySummary { requests: usize, hits: usize, misses: usize, hit_depth: usize, reuse_ratio: f64, memory_bytes: usize, evictions: u64, invalidations: u64 }
fn replay(path: PathBuf, budget: usize) -> Result<(), Box<dyn std::error::Error>> {
    let index = PrefixIndex::new(budget); let mut requests=0; let mut hits=0; let mut hit_depth=0; let reader=BufReader::new(File::open(path)?);
    for (line_no, line) in reader.lines().enumerate() { let line=line?; if line.trim().is_empty() { continue; } let record: Record=serde_json::from_str(&line).map_err(|e| format!("line {}: {e}", line_no+1))?;
        match record { Record::Insert { tokens, artifact } => index.insert(&tokens, artifact)?, Record::Invalidate { tokens } => { index.invalidate(&tokens); }, Record::Request { tokens } => { requests+=1; if let Some(m)=index.longest_prefix(&tokens) { hits+=1; hit_depth+=m.depth; } } }
    }
    let s=index.stats(); let summary=ReplaySummary { requests, hits, misses: requests-hits, hit_depth, reuse_ratio: if requests==0 {0.0} else {hits as f64/requests as f64}, memory_bytes:s.memory_bytes, evictions:s.evictions, invalidations:s.invalidations };
    println!("{}", serde_json::to_string(&summary)?); Ok(())
}
fn bench(corpus: usize, sharing: usize, query_len: usize, queries: usize, budget: usize) -> Result<(), Box<dyn std::error::Error>> {
    let index=PrefixIndex::new(budget); let shared: Vec<u32>=(1..=sharing.min(query_len) as u32).collect();
    for n in 0..corpus { let mut tokens=shared.clone(); if tokens.len() < query_len { tokens.push(1_000_000+n as u32); } tokens.extend((0..query_len.saturating_sub(tokens.len())).map(|x| (x as u32).wrapping_add(2_000_000+n as u32*query_len as u32))); let a=Artifact { id: format!("a{n:08}"), kind:"kv-prefix".into(), location:format!("external/{n:08}"), bytes: 0, generation:1 }; let _=index.insert(&tokens,a); }
    let requests: Vec<Vec<u32>>=(0..queries).map(|q| { let mut t=shared.clone(); if t.len() < query_len { t.push(1_000_000+(q % corpus.max(1)) as u32); } t.extend((0..query_len.saturating_sub(t.len())).map(|x| (x as u32).wrapping_add(2_000_000+(q % corpus.max(1)) as u32*query_len as u32))); t }).collect();
    let start=Instant::now(); let mut indexed_depth=0usize; for q in &requests { indexed_depth+=index.longest_prefix(q).map_or(0,|m|m.depth); } let indexed_ns=start.elapsed().as_nanos();
    let mut naive_depth=0usize; let start=Instant::now(); for q in &requests { naive_depth+= (0..corpus).map(|n| { let mut t=shared.clone(); if t.len() < query_len { t.push(1_000_000+n as u32); } t.extend((0..query_len.saturating_sub(t.len())).map(|x| (x as u32).wrapping_add(2_000_000+n as u32*query_len as u32))); t.iter().zip(q).take_while(|(a,b)|a==b).count() }).max().unwrap_or(0); } let naive_ns=start.elapsed().as_nanos();
    #[derive(Serialize)] struct Output { corpus:usize, sharing:usize, query_len:usize, queries:usize, indexed_total_hit_depth:usize, naive_total_hit_depth:usize, memory_bytes:usize, evictions:u64, indexed_elapsed_ns:u128, naive_elapsed_ns:u128 }
    let s=index.stats(); println!("{}",serde_json::to_string(&Output { corpus,sharing,query_len,queries,indexed_total_hit_depth:indexed_depth,naive_total_hit_depth:naive_depth,memory_bytes:s.memory_bytes,evictions:s.evictions,indexed_elapsed_ns:indexed_ns,naive_elapsed_ns:naive_ns })?); Ok(())
}
fn main() -> Result<(), Box<dyn std::error::Error>> { match Cli::parse().command { Command::Replay { trace,budget }=>replay(trace,budget), Command::Bench { corpus,sharing,query_len,queries,budget }=>bench(corpus,sharing,query_len,queries,budget) } }
