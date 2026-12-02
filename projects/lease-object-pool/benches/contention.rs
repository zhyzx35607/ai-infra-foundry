use lease_object_pool::ObjectPool;
use std::hint::black_box;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

// Small deterministic xorshift generator keeps worker workloads reproducible.
fn next(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}

fn main() {
    const THREADS: usize = 8;
    const ITERATIONS: usize = 20_000;
    for capacity in [1, 2, 4, 8] {
        let total_created = Arc::new(AtomicU64::new(0));
        let counter = Arc::clone(&total_created);
        let pool = ObjectPool::new(capacity, move || {
            counter.fetch_add(1, Ordering::Relaxed);
            0u64
        });
        let start = Instant::now();
        let workers: Vec<_> = (0..THREADS).map(|worker| {
            let pool = pool.clone();
            thread::spawn(move || {
                let mut rng = 0x9e37_79b9_7f4a_7c15_u64 ^ worker as u64;
                for _ in 0..ITERATIONS {
                    let mut value = pool.acquire().expect("pool open");
                    *value = next(&mut rng);
                    black_box(*value);
                    if next(&mut rng) & 7 == 0 { thread::sleep(Duration::from_micros(1)); }
                }
            })
        }).collect();
        for worker in workers { worker.join().unwrap(); }
        let elapsed = start.elapsed();
        let metrics = pool.metrics();
        assert!(metrics.created as usize <= capacity);
        assert_eq!(metrics.active, 0);
        assert_eq!(metrics.idle, metrics.created as usize);
        assert!(metrics.reused > 0);
        println!("capacity={capacity} ops={} elapsed_ms={} ops_per_sec={} created={} reused={} discarded={}",
            THREADS * ITERATIONS, elapsed.as_millis(),
            (THREADS * ITERATIONS) as f64 / elapsed.as_secs_f64(),
            metrics.created, metrics.reused, metrics.discarded);
        pool.shutdown();
        assert_eq!(pool.metrics().discarded, metrics.idle as u64);
    }
}
