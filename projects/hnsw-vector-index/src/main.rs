use clap::Parser;
use hnsw_vector_index::{HnswConfig, HnswIndex, Metric};
use std::time::Instant;

#[derive(Parser)]
#[command(about = "Deterministic HNSW versus exact vector search benchmark")]
struct Args {
    #[arg(long, default_value_t = 1000)]
    count: usize,
    #[arg(long, default_value_t = 24)]
    dimension: usize,
    #[arg(long, default_value_t = 10)]
    k: usize,
    #[arg(long, default_value_t = 64)]
    m: usize,
    #[arg(long, default_value_t = 200)]
    ef_construction: usize,
    #[arg(long, default_value_t = 100)]
    ef_search: usize,
    #[arg(long, default_value_t = 42)]
    seed: u64,
}
fn main() {
    if let Err(e) = run() {
        eprintln!("{e}");
        std::process::exit(2)
    }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let a = Args::parse();
    if a.count == 0 || a.dimension == 0 || a.k == 0 {
        return Err("count, dimension and k must be positive".into());
    }
    let config = HnswConfig {
        m: a.m,
        ef_construction: a.ef_construction,
        ef_search: a.ef_search,
        seed: a.seed,
    };
    let mut index = HnswIndex::new(a.dimension, Metric::SquaredL2, config)?;
    let mut rng = a.seed;
    for _ in 0..a.count {
        let mut v = Vec::with_capacity(a.dimension);
        for _ in 0..a.dimension {
            rng = rng.wrapping_add(0x9e3779b97f4a7c15);
            let mut z = rng;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d049bb133111eb);
            z ^= z >> 31;
            v.push(((z >> 40) as f32) / (1u32 << 24) as f32);
        }
        index.insert(v)?;
    }
    let query: Vec<f32> = (0..a.dimension).map(|i| (i as f32 * 0.37).sin()).collect();
    let t = Instant::now();
    let approx = index.search(&query, a.k)?;
    let approx_us = t.elapsed().as_micros();
    let t = Instant::now();
    let exact = index.exact_search(&query, a.k)?;
    let exact_us = t.elapsed().as_micros();
    let hits = approx
        .iter()
        .filter(|x| exact.iter().any(|y| x.0 == y.0))
        .count();
    let recall = hits as f64 / a.k as f64;
    println!("seed={} count={} dimension={} k={} m={} ef_construction={} ef_search={} bytes={} approx_us={} exact_us={} recall={:.6}",a.seed,a.count,a.dimension,a.k,a.m,a.ef_construction,a.ef_search,index.estimated_bytes(),approx_us,exact_us,recall);
    println!("approx={:?}", approx);
    println!("exact={:?}", exact);
    Ok(())
}
