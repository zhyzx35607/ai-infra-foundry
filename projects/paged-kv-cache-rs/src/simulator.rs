//! A small, deterministic scheduler workload for the paged KV cache.
//!
//! The workload is intentionally fixed: it creates shared prefixes, forces
//! copy-on-write, fills a tenant quota, and then allocates under pressure while
//! one sequence remains pinned. Timing values are observed wall-clock values;
//! the operation order and resulting state transitions are deterministic.

use crate::cache::{Cache, CacheConfig};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::time::Instant;

fn timed<T>(total_ns: &mut u128, samples: &mut u64, operation: impl FnOnce() -> T) -> T {
    let start = Instant::now();
    let result = operation();
    *total_ns += start.elapsed().as_nanos();
    *samples += 1;
    result
}

fn fail(message: impl std::fmt::Display) -> String {
    message.to_string()
}

/// Run the fixed workload and return its machine-readable metrics.
///
/// `reuse_ratio` is shared prefix tokens divided by shared prefix tokens plus
/// successfully appended tokens. `fragmentation_bytes` reports the allocator's
/// current unusable/alignment waste, as provided by `CacheStats`.
pub fn run_deterministic() -> Result<Value, String> {
    let mut tenant_quotas = HashMap::new();
    tenant_quotas.insert("tenant-a".to_owned(), 4);
    tenant_quotas.insert("tenant-b".to_owned(), 3);

    let config = CacheConfig {
        layers: 2,
        kv_heads: 2,
        head_dim: 6,
        block_tokens: 4,
        element_bytes: 2,
        alignment_bytes: 256,
        // Each page carries 384 payload bytes and is aligned to 512 bytes;
        // the remaining 128-byte capacity tail cannot hold another page.
        capacity_bytes: 5 * 512 + 128,
        tenant_quotas,
    };
    let mut cache = Cache::new(config).map_err(fail)?;
    let mut latency_total_ns = 0_u128;
    let mut latency_samples = 0_u64;
    let mut successfully_appended_tokens = 0_usize;
    let mut reused_prefix_tokens = 0_usize;
    let mut peak_resident_bytes = 0_usize;
    let mut peak_resident_blocks = 0_usize;

    let mut sample_peak = |cache: &Cache| {
        let stats = cache.stats();
        peak_resident_bytes = peak_resident_bytes.max(stats.resident_bytes);
        peak_resident_blocks = peak_resident_blocks.max(stats.resident_blocks);
    };

    let parent = cache.create_sequence("tenant-a").map_err(fail)?;
    timed(&mut latency_total_ns, &mut latency_samples, || {
        cache.append(parent, 8)
    })
    .map_err(fail)?;
    successfully_appended_tokens += 8;
    sample_peak(&cache);

    let full_prefix = cache.fork_prefix(parent, 8).map_err(fail)?;
    reused_prefix_tokens += 8;
    sample_peak(&cache);

    let partial_prefix = cache.fork_prefix(parent, 6).map_err(fail)?;
    reused_prefix_tokens += 6;
    sample_peak(&cache);

    // The first branch grows past a page boundary; the second mutates a
    // shared partial page and must receive a private copy before appending.
    timed(&mut latency_total_ns, &mut latency_samples, || {
        cache.append(full_prefix, 4)
    })
    .map_err(fail)?;
    successfully_appended_tokens += 4;
    sample_peak(&cache);
    timed(&mut latency_total_ns, &mut latency_samples, || {
        cache.append(partial_prefix, 1)
    })
    .map_err(fail)?;
    successfully_appended_tokens += 1;
    sample_peak(&cache);

    // All four tenant-a blocks are now resident and pinned, so this request
    // must fail without evicting a live pinned prefix.
    cache.pin(parent, true).map_err(fail)?;
    cache.pin(full_prefix, true).map_err(fail)?;
    cache.pin(partial_prefix, true).map_err(fail)?;
    let quota_probe = cache.create_sequence("tenant-a").map_err(fail)?;
    let quota_exhaustion_observed = timed(&mut latency_total_ns, &mut latency_samples, || {
        cache.append(quota_probe, 1)
    })
    .is_err();
    if !quota_exhaustion_observed {
        return Err("expected tenant-a quota exhaustion did not occur".to_owned());
    }
    sample_peak(&cache);

    cache.pin(full_prefix, false).map_err(fail)?;
    cache.pin(partial_prefix, false).map_err(fail)?;

    let evictions_before_b = cache.stats().evictions;
    let tenant_b = cache.create_sequence("tenant-b").map_err(fail)?;
    timed(&mut latency_total_ns, &mut latency_samples, || {
        cache.append(tenant_b, 8)
    })
    .map_err(fail)?;
    successfully_appended_tokens += 8;
    sample_peak(&cache);

    // The resident pool is full. Growing tenant-b needs one more page, forcing
    // the clock policy to reclaim an unpinned tenant-a branch. The parent is
    // pinned and must survive.
    timed(&mut latency_total_ns, &mut latency_samples, || {
        cache.append(tenant_b, 4)
    })
    .map_err(fail)?;
    successfully_appended_tokens += 4;
    sample_peak(&cache);
    let evictions_after_pressure = cache.stats().evictions;
    let eviction_observed = evictions_after_pressure > evictions_before_b;
    let pinned_sequence_survived = cache.sequence_tokens(parent).ok() == Some(8);
    if !eviction_observed {
        return Err("expected pressure allocation to evict an unpinned sequence".to_owned());
    }
    if !pinned_sequence_survived {
        return Err("pinned parent sequence did not survive pressure".to_owned());
    }

    let before_cleanup = cache.stats();
    let bounded_before_cleanup = before_cleanup.resident_bytes <= before_cleanup.capacity_bytes;
    if !bounded_before_cleanup || peak_resident_bytes > before_cleanup.capacity_bytes {
        return Err("resident memory exceeded configured capacity".to_owned());
    }
    cache.validate().map_err(fail)?;

    // Release every sequence that survived eviction. Stale ids are expected
    // for sequences reclaimed by the clock policy and are skipped.
    for id in [parent, full_prefix, partial_prefix, quota_probe, tenant_b] {
        if cache.sequence_tokens(id).is_ok() {
            cache.pin(id, false).map_err(fail)?;
            cache.release(id).map_err(fail)?;
        }
    }
    cache.validate().map_err(fail)?;
    let final_stats = cache.stats();
    let no_leaked_blocks = final_stats.resident_blocks == 0
        && final_stats.resident_bytes == 0
        && final_stats.sequences == 0;
    if !no_leaked_blocks {
        return Err(format!(
            "cleanup leaked cache state: {} resident blocks across {} sequences",
            final_stats.resident_blocks, final_stats.sequences
        ));
    }

    let denominator = reused_prefix_tokens + successfully_appended_tokens;
    let reuse_ratio = if denominator == 0 {
        0.0
    } else {
        reused_prefix_tokens as f64 / denominator as f64
    };
    let average_latency_ns = if latency_samples == 0 {
        0.0
    } else {
        latency_total_ns as f64 / latency_samples as f64
    };
    let fragmentation_ratio = if before_cleanup.capacity_bytes == 0 {
        0.0
    } else {
        before_cleanup.fragmentation_bytes as f64 / before_cleanup.capacity_bytes as f64
    };

    Ok(json!({
        "scenario": "deterministic_prefix_fork_quota_pin_eviction",
        "allocation_latency_ns_total": latency_total_ns,
        "allocation_latency_ns_average": average_latency_ns,
        "allocation_latency_samples": latency_samples,
        "reuse_ratio": reuse_ratio,
        "reused_prefix_tokens": reused_prefix_tokens,
        "successfully_appended_tokens": successfully_appended_tokens,
        "fragmentation_bytes": before_cleanup.fragmentation_bytes,
        "fragmentation_ratio": fragmentation_ratio,
        "evictions": final_stats.evictions,
        "peak_resident_bytes": peak_resident_bytes,
        "peak_resident_blocks": peak_resident_blocks,
        "capacity_bytes": before_cleanup.capacity_bytes,
        "block_bytes": before_cleanup.block_bytes,
        "payload_bytes_per_block": before_cleanup.payload_bytes_per_block,
        "resident_bytes_before_cleanup": before_cleanup.resident_bytes,
        "resident_blocks_before_cleanup": before_cleanup.resident_blocks,
        "free_blocks_before_cleanup": before_cleanup.free_blocks,
        "shared_blocks_before_cleanup": before_cleanup.shared_blocks,
        "quota_exhaustion_observed": quota_exhaustion_observed,
        "eviction_observed": eviction_observed,
        "pinned_sequence_survived": pinned_sequence_survived,
        "bounded_resident_memory": bounded_before_cleanup
            && peak_resident_bytes <= before_cleanup.capacity_bytes,
        "invariants_hold": true,
        "no_leaked_blocks": no_leaked_blocks,
        "final_resident_bytes": final_stats.resident_bytes,
        "final_resident_blocks": final_stats.resident_blocks,
        "final_live_sequences": final_stats.sequences,
        "expected_failure_count": 1,
    }))
}

/// Print the deterministic workload result as a single JSON line.
pub fn run_cli() -> Result<(), String> {
    let metrics = run_deterministic()?;
    println!("{}", serde_json::to_string_pretty(&metrics).map_err(fail)?);
    Ok(())
}
