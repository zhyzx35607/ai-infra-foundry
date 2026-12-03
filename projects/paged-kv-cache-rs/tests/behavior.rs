use std::collections::HashMap;

use paged_kv_cache::{Cache, CacheConfig, CacheError};

fn config(capacity_blocks: usize, tenant_quotas: HashMap<String, usize>) -> CacheConfig {
    CacheConfig {
        layers: 1,
        kv_heads: 2,
        head_dim: 3,
        block_tokens: 4,
        element_bytes: 2,
        alignment_bytes: 256,
        capacity_bytes: capacity_blocks * 256,
        tenant_quotas,
    }
}

#[test]
fn block_size_is_aligned_and_invalid_dimensions_are_rejected() {
    let config = config(4, HashMap::new());
    // 1 layer * K/V * 2 heads * 3 dims * 4 tokens * 2 bytes = 96 bytes.
    assert_eq!(config.block_bytes().unwrap(), 256);

    let mut invalid = config.clone();
    invalid.alignment_bytes = 0;
    assert!(invalid.block_bytes().is_err());

    let mut overflowing = config;
    overflowing.layers = usize::MAX;
    assert!(matches!(
        overflowing.block_bytes(),
        Err(CacheError::ArithmeticOverflow)
    ));
}

#[test]
fn fork_shares_prefix_then_copy_on_write_preserves_both_sequences() {
    let mut cache = Cache::new(config(8, HashMap::new())).unwrap();
    let parent = cache.create_sequence("tenant-a").unwrap();
    cache.append(parent, 4).unwrap();

    let branch = cache.fork_prefix(parent, 3).unwrap();
    assert_eq!(cache.stats().resident_blocks, 1);
    assert_eq!(cache.stats().shared_blocks, 1);
    assert_eq!(cache.sequence_tokens(branch).unwrap(), 3);

    cache.append(branch, 1).unwrap();
    assert_eq!(cache.sequence_tokens(parent).unwrap(), 4);
    assert_eq!(cache.sequence_tokens(branch).unwrap(), 4);
    assert_eq!(cache.stats().resident_blocks, 2);
    assert_eq!(cache.stats().shared_blocks, 0);
    cache.validate().unwrap();

    cache.release(parent).unwrap();
    cache.release(branch).unwrap();
    let stats = cache.stats();
    assert_eq!(stats.resident_blocks, 0);
    assert_eq!(stats.free_blocks, 8);
    cache.validate().unwrap();
}

#[test]
fn tenant_quota_failure_does_not_grow_the_sequence() {
    let quotas = HashMap::from([("tenant-a".to_owned(), 1)]);
    let mut cache = Cache::new(config(4, quotas)).unwrap();
    let sequence = cache.create_sequence("tenant-a").unwrap();
    cache.append(sequence, 4).unwrap();

    assert!(cache.append(sequence, 1).is_err());
    assert_eq!(cache.sequence_tokens(sequence).unwrap(), 4);
    assert_eq!(cache.stats().resident_blocks, 1);
    cache.validate().unwrap();
}

#[test]
fn clock_eviction_skips_pinned_sequences_and_reclaims_unpinned_pages() {
    let mut cache = Cache::new(config(2, HashMap::new())).unwrap();
    let pinned = cache.create_sequence("tenant-a").unwrap();
    cache.append(pinned, 4).unwrap();
    cache.pin(pinned, true).unwrap();

    let victim = cache.create_sequence("tenant-a").unwrap();
    cache.append(victim, 4).unwrap();
    let replacement = cache.create_sequence("tenant-a").unwrap();
    cache.append(replacement, 4).unwrap();

    assert_eq!(cache.sequence_tokens(pinned).unwrap(), 4);
    assert!(cache.sequence_tokens(victim).is_err());
    assert_eq!(cache.sequence_tokens(replacement).unwrap(), 4);
    assert!(cache.stats().evictions >= 1);
    assert_eq!(cache.stats().resident_blocks, 2);
    cache.validate().unwrap();

    cache.release(pinned).unwrap();
    cache.release(replacement).unwrap();
    assert_eq!(cache.stats().resident_blocks, 0);
    cache.validate().unwrap();
}

#[test]
fn allocation_fails_when_every_resident_sequence_is_pinned() {
    let mut cache = Cache::new(config(1, HashMap::new())).unwrap();
    let pinned = cache.create_sequence("tenant-a").unwrap();
    cache.append(pinned, 4).unwrap();
    cache.pin(pinned, true).unwrap();

    let contender = cache.create_sequence("tenant-a").unwrap();
    assert!(cache.append(contender, 1).is_err());
    assert_eq!(cache.sequence_tokens(pinned).unwrap(), 4);
    assert_eq!(cache.sequence_tokens(contender).unwrap(), 0);
    assert_eq!(cache.stats().resident_blocks, 1);
    cache.validate().unwrap();
}

#[test]
fn request_larger_than_the_entire_pool_does_not_evict_live_sequences() {
    let mut cache = Cache::new(config(1, HashMap::new())).unwrap();
    let sequence = cache.create_sequence("tenant-a").unwrap();
    cache.append(sequence, 4).unwrap();

    assert_eq!(
        cache.append(sequence, 8),
        Err(CacheError::CapacityExceeded {
            requested_blocks: 2,
            capacity_blocks: 1,
        })
    );
    assert_eq!(cache.sequence_tokens(sequence).unwrap(), 4);
    assert_eq!(cache.stats().evictions, 0);
    assert_eq!(cache.stats().resident_blocks, 1);
    cache.validate().unwrap();
}
