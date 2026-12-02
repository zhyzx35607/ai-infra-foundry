use paged_bitmap_index::BitmapIndex;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let seed = args
        .get(1)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(357);
    let repeats = args
        .get(2)
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(5)
        .max(1);
    let count = args
        .get(3)
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(100_000)
        .max(1);
    println!("seed={seed} repeats={repeats} identifiers={count}");
    for (name, values) in workloads(seed, count) {
        let index = BitmapIndex::new(values);
        let other = BitmapIndex::new(index.to_vec().into_iter().step_by(2));
        let encoded = index
            .encode_pages(64 * 1024)
            .expect("benchmark page encoding");
        let left = index.to_vec();
        let started = Instant::now();
        for _ in 0..repeats {
            std::hint::black_box(index.union(&other));
        }
        let union_ns = started.elapsed().as_nanos() / repeats as u128;
        let started = Instant::now();
        for _ in 0..repeats {
            std::hint::black_box(index.intersection(&other));
        }
        let intersection_ns = started.elapsed().as_nanos() / repeats as u128;
        let started = Instant::now();
        for _ in 0..repeats {
            std::hint::black_box(index.difference(&other));
        }
        let difference_ns = started.elapsed().as_nanos() / repeats as u128;
        let started = Instant::now();
        for _ in 0..repeats {
            std::hint::black_box(index.contains(left[left.len() / 2]));
        }
        let contains_ns = started.elapsed().as_nanos() / repeats as u128;
        println!("workload={name} cardinality={} containers={} memory_bytes={} encoded_bytes={} union_ns={union_ns} intersection_ns={intersection_ns} difference_ns={difference_ns} contains_ns={contains_ns}", index.len(), index.container_count(), index.memory_cost(), encoded.len());
    }
}

fn workloads(seed: u64, count: usize) -> Vec<(&'static str, Vec<u32>)> {
    let mut rng = seed;
    let mut next = || {
        rng = rng
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (rng >> 32) as u32
    };
    let sparse = (0..count).map(|_| next() % 16_777_216).collect();
    let clustered = (0..count)
        .map(|i| (((i / 500) % 256) * 65_536 + (i % 500)) as u32)
        .collect();
    let dense = (0..count).map(|i| i as u32).collect();
    vec![
        ("sparse", sparse),
        ("clustered", clustered),
        ("dense", dense),
    ]
}
