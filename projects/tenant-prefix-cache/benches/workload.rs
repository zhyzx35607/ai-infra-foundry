use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

use tenant_prefix_cache::{CacheConfig, PrefixCache};

const TENANTS: usize = 4;
const ENTRIES_PER_TENANT: usize = 4_096;
const OPERATIONS_PER_THREAD: usize = 100_000;

fn main() {
    let cache = Arc::new(
        PrefixCache::new(CacheConfig {
            capacity_tokens: 600_000,
            per_tenant_quota_tokens: 180_000,
            capacity_bytes: 32 * 1024 * 1024,
            per_tenant_quota_bytes: 8 * 1024 * 1024,
            protected_capacity: 150_000,
        })
        .expect("benchmark cache config is valid"),
    );

    let keys = (0..TENANTS)
        .map(|tenant| {
            let mut tenant_keys = Vec::with_capacity(ENTRIES_PER_TENANT);
            for entry in 0..ENTRIES_PER_TENANT {
                let tokens = benchmark_tokens(tenant, entry);
                let state = if entry % 64 == 0 {
                    b"shared-static-kv-page".to_vec()
                } else {
                    format!("kv-block-{tenant}-{entry}").into_bytes()
                };
                cache
                    .insert(&format!("bench-{tenant}"), &tokens, state, None, false)
                    .expect("benchmark preload fits configured capacity");
                tenant_keys.push(tokens);
            }
            tenant_keys
        })
        .collect::<Vec<_>>();

    let mut isolation_probes = 0_u64;
    let mut isolation_findings = 0_u64;
    for (tenant_number, tenant_keys) in keys.iter().enumerate() {
        let other_tenant = (tenant_number + 1) % TENANTS;
        let foreign_tokens = &tenant_keys[0];
        isolation_probes += 1;
        if cache
            .lookup(&format!("bench-{other_tenant}"), foreign_tokens)
            .is_some()
        {
            isolation_findings += 1;
        }
    }

    let started = Instant::now();
    let (hits, reuse_depth) = std::thread::scope(|scope| {
        let mut workers = Vec::with_capacity(TENANTS);
        for (tenant_number, tenant_keys) in keys.iter().enumerate() {
            let cache = Arc::clone(&cache);
            workers.push(scope.spawn(move || {
                let tenant = format!("bench-{tenant_number}");
                let mut hits = 0_u64;
                let mut reuse_depth = 0_u64;
                for operation in 0..OPERATIONS_PER_THREAD {
                    let key_index =
                        (operation.wrapping_mul(17) + tenant_number) % tenant_keys.len();
                    if let Some(hit) = cache.lookup(&tenant, black_box(&tenant_keys[key_index])) {
                        hits += 1;
                        reuse_depth += hit.matched_tokens as u64;
                        black_box(hit.block.data());
                    }
                }
                (hits, reuse_depth)
            }));
        }

        workers
            .into_iter()
            .map(|worker| worker.join().expect("benchmark worker completed"))
            .fold((0_u64, 0_u64), |(total_hits, total_depth), result| {
                (total_hits + result.0, total_depth + result.1)
            })
    });
    let elapsed = started.elapsed();
    let operations = (TENANTS * OPERATIONS_PER_THREAD) as u64;
    let stats = cache.stats();
    let mean_reuse_depth = if hits == 0 {
        0.0
    } else {
        reuse_depth as f64 / hits as f64
    };
    let hit_rate = hits as f64 / operations as f64;
    let throughput = operations as f64 / elapsed.as_secs_f64();

    println!("benchmark=concurrent_read_mostly_prefix_lookup");
    println!("threads={TENANTS}");
    println!("operations={operations}");
    println!("elapsed_seconds={:.6}", elapsed.as_secs_f64());
    println!("lookups_per_second={throughput:.0}");
    println!("hits={hits}");
    println!("hit_rate={hit_rate:.6}");
    println!("mean_reuse_depth={mean_reuse_depth:.3}");
    println!("resident_tokens={}", stats.resident_tokens);
    println!("shared_payload_bytes={}", stats.shared_payload_bytes);
    println!("private_payload_bytes={}", stats.private_payload_bytes);
    println!("evictions_ttl={}", stats.eviction_causes.ttl);
    println!(
        "evictions_tenant_quota={}",
        stats.eviction_causes.tenant_quota
    );
    println!("evictions_capacity={}", stats.eviction_causes.capacity);
    println!("isolation_probes={isolation_probes}");
    println!("cross_tenant_isolation_findings={isolation_findings}");
}

fn benchmark_tokens(tenant: usize, entry: usize) -> Vec<u32> {
    let group = entry / 32;
    let mut tokens = vec![40_000 + tenant as u32, 50_000 + group as u32];
    tokens.extend((0..14).map(|offset| entry as u32 + offset * 1_000));
    tokens
}
