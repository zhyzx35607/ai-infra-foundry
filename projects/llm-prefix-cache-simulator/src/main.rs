use std::fs::File;
use std::io::{self, Write};
use llm_prefix_cache_simulator::{parse_jsonl, synthetic, Config, Policy, Simulator};

fn main() { if let Err(e) = run() { eprintln!("error: {e}"); std::process::exit(2); } }

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut policy = None; let mut trace = None; let mut seed = 7u64; let mut count = 1000usize; let mut capacity = 1 << 20; let mut bytes_per_token = 16usize;
    let mut i = 0;
    while i < args.len() { let value = args.get(i + 1).ok_or_else(|| format!("missing value for {}", args[i]))?; match args[i].as_str() { "--policy" => policy = Some(Policy::parse(value)?), "--trace" => trace = Some(value.clone()), "--seed" => seed = value.parse().map_err(|_| "invalid seed")?, "--count" => count = value.parse().map_err(|_| "invalid count")?, "--capacity" => capacity = value.parse().map_err(|_| "invalid capacity")?, "--bytes-per-token" => bytes_per_token = value.parse().map_err(|_| "invalid bytes-per-token")?, _ => return Err(format!("unknown option {}", args[i])) } i += 2; }
    let requests = if let Some(path) = trace { parse_jsonl(File::open(path).map_err(|e| e.to_string())?, 64 * 1024 * 1024, 1_000_000)? } else { synthetic(seed, count, 64) };
    let policies = policy.map(|p| vec![p]).unwrap_or_else(|| vec![Policy::Lru, Policy::Frequency, Policy::SizeAware]);
    for p in policies { let mut sim = Simulator::new(Config { capacity_bytes: capacity, bytes_per_token, min_admit_tokens: 1 }, p)?; let r = sim.run(&requests); println!("policy={} requests={} hit_rate={:.4} token_reuse={:.4} evictions={} peak_bytes={} final_bytes={} utilization={:.4} saved_tokens={} prefill_saved_fraction={:.4}", r.policy, r.requests, ratio(r.hits, r.requests), ratio(r.hit_tokens, r.requested_tokens), r.evictions, r.peak_bytes, r.final_bytes, ratio(r.final_bytes, r.capacity_bytes), r.saved_tokens, r.prefill_saved_fraction); }
    let _ = io::stdout().flush(); Ok(())
}
fn ratio(a: usize, b: usize) -> f64 { if b == 0 { 0.0 } else { a as f64 / b as f64 } }
