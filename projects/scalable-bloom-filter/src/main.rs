use clap::{Parser, Subcommand};
use scalable_bloom_filter::{plan_layer, Config, ScalableBloomFilter};
use std::fs;
use std::time::Instant;

#[derive(Parser)]
#[command(about = "Scalable Bloom filter workload and serialization utility")]
struct Cli { #[command(subcommand)] command: Command }
#[derive(Subcommand)]
enum Command {
    Size { #[arg(long)] capacity: usize, #[arg(long)] fpp: f64 },
    Insert { #[arg(long)] file: String, #[arg(required = true)] keys: Vec<String> },
    Contains { #[arg(long)] file: String, #[arg(required = true)] keys: Vec<String> },
    New { #[arg(long)] file: String, #[arg(long)] capacity: usize, #[arg(long)] fpp: f64, #[arg(long, default_value_t = 2)] growth: usize, #[arg(long, default_value_t = 0.5)] tightening: f64, #[arg(long, default_value_t = 317)] seed: u64 },
    Bench { #[arg(long, default_value_t = 100_000)] items: usize, #[arg(long, default_value_t = 100_000)] queries: usize,
        #[arg(long, default_value_t = 0.01)] fpp: f64, #[arg(long, default_value_t = 20_000)] capacity: usize,
        #[arg(long, default_value_t = 0.2)] overlap: f64, #[arg(long, default_value_t = 317)] seed: u64 },
    Inspect { file: String },
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    match Cli::parse().command {
        Command::Size { capacity, fpp } => {
            let sizing = plan_layer(capacity, fpp)?;
            println!("bits={} hashes={} bytes={} kibibytes={:.3}", sizing.bit_count, sizing.probes, sizing.bytes, sizing.bytes as f64 / 1024.0);
        }
        Command::New { file, capacity, fpp, growth, tightening, seed } => {
            let filter = ScalableBloomFilter::new(Config { initial_capacity: capacity, false_positive_rate: fpp, growth_factor: growth, tightening_ratio: tightening, seed })?;
            fs::write(file, filter.save()?)?;
        }
        Command::Insert { file, keys } => {
            let mut filter = ScalableBloomFilter::from_bytes(&fs::read(&file)?)?;
            for key in keys { filter.insert(key.as_bytes())?; }
            fs::write(file, filter.save()?)?;
        }
        Command::Contains { file, keys } => {
            let filter = ScalableBloomFilter::from_bytes(&fs::read(file)?)?;
            for key in keys { println!("{}\t{}", key, filter.contains(key.as_bytes())); }
        }
        Command::Bench { items, queries, fpp, capacity, overlap, seed } => {
            if queries == 0 || capacity == 0 || !overlap.is_finite() || !(0.0..=1.0).contains(&overlap) { return Err("queries and capacity must be positive and overlap between zero and one".into()); }
            let config = Config { initial_capacity: capacity, false_positive_rate: fpp, growth_factor: 2, tightening_ratio: 0.5, seed };
            let mut left = ScalableBloomFilter::new(config.clone())?;
            let mut right = ScalableBloomFilter::new(config)?;
            for i in 0..items { left.insert(format!("key-{i}").as_bytes())?; }
            let shared = (items as f64 * overlap).round() as usize;
            for i in 0..items { right.insert(format!("key-{}", if i < shared { i } else { i + items }).as_bytes())?; }
            let mut merged = left.clone();
            if let Err(error) = merged.merge(&right) {
                return Err(format!("partition merge exceeds compatible layer capacity; reduce --items or increase --capacity: {error}").into());
            }
            for i in 0..items { if !merged.contains(format!("key-{i}").as_bytes()) { return Err("false negative among inserted keys".into()); } }
            for i in 0..items { if !merged.contains(format!("key-{}", if i < shared { i } else { i + items }).as_bytes()) { return Err("false negative among merged keys".into()); } }
            let absent: Vec<String> = (0..queries).map(|i| format!("absent-{i}")).collect();
            let start = Instant::now();
            let false_positives = absent.iter().filter(|key| merged.contains(key.as_bytes())).count();
            let elapsed = start.elapsed();
            let empirical = false_positives as f64 / queries as f64;
            let estimated = merged.estimated_false_positive_rate();
            let tolerance = (5.0 * (estimated * (1.0 - estimated) / queries as f64).sqrt()).max(0.002);
            println!("items_per_partition={items} overlap={overlap:.3} queries={queries}");
            println!("empirical_fpp={empirical:.6} estimate={estimated:.6} configured_fpp={fpp:.6} tolerance={tolerance:.6}");
            println!("layers={} memory_bytes={} lookup_per_second={:.0}", merged.layers().len(), merged.estimated_memory_bytes(), queries as f64 / elapsed.as_secs_f64());
            if empirical > (fpp + tolerance).min(1.0) { return Err("empirical false-positive rate exceeded configured bound and statistical tolerance".into()); }
        }
        Command::Inspect { file } => {
            let filter = ScalableBloomFilter::from_bytes(&fs::read(file)?)?;
            println!("layers={} memory_bytes={} estimated_fpp={:.6}", filter.layers().len(), filter.estimated_memory_bytes(), filter.estimated_false_positive_rate());
        }
    }
    Ok(())
}
fn main() { if let Err(error) = run() { eprintln!("{error}"); std::process::exit(2); } }
