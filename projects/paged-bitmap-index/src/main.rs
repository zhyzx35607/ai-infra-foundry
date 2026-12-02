use paged_bitmap_index::BitmapIndex;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let seed = args.get(1).and_then(|s| s.parse::<u64>().ok()).unwrap_or(357);
    let repeats = args.get(2).and_then(|s| s.parse::<usize>().ok()).unwrap_or(1).max(1);
    println!("seed={seed} repeats={repeats}");
    for (name, values) in workloads(seed) {
        let index = BitmapIndex::new(values);
        let encoded = index.encode_pages(64 * 1024).expect("benchmark page encoding");
        let started = Instant::now();
        for _ in 0..repeats { std::hint::black_box(index.union(&index)); }
        let elapsed = started.elapsed();
        let ops_per_second = repeats as f64 / elapsed.as_secs_f64().max(f64::MIN_POSITIVE);
        println!("workload={name} cardinality={} containers={} memory_bytes={} encoded_bytes={} union_ops_per_sec={ops_per_second:.0}", index.len(), index.container_count(), index.memory_cost(), encoded.len());
    }
}

fn workloads(seed: u64) -> Vec<(&'static str, Vec<u32>)> {
    let mut rng = seed;
    let mut next = || { rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407); (rng >> 32) as u32 };
    let sparse = (0..20_000).map(|_| next() % 16_777_216).collect();
    let clustered = (0..20_000).map(|i| (i / 500) * 65_536 + (i % 500)).collect();
    let dense = (0..1_000_000).map(|i| i as u32).collect();
    vec![("sparse", sparse), ("clustered", clustered), ("dense", dense)]
}
