use std::sync::Arc;
use std::thread;
use std::time::Duration;

use tenant_prefix_cache::{CacheConfig, PrefixCache};

fn new_cache(capacity_tokens: usize, per_tenant_quota_tokens: usize) -> PrefixCache {
    PrefixCache::new(CacheConfig {
        capacity_tokens,
        capacity_bytes: capacity_tokens * 16,
        per_tenant_quota_tokens,
        per_tenant_quota_bytes: per_tenant_quota_tokens * 16,
        protected_capacity: capacity_tokens / 2,
    })
    .expect("valid cache configuration")
}

#[test]
fn equal_payloads_share_a_block_while_distinct_payloads_keep_their_content() {
    let cache = new_cache(16, 16);
    let first = cache
        .insert("tenant-a", &[1], vec![1, 2, 3], None, false)
        .unwrap();
    let duplicate = cache
        .insert("tenant-a", &[2], vec![1, 2, 3], None, false)
        .unwrap();
    let distinct = cache
        .insert("tenant-a", &[3], vec![1, 2, 4], None, false)
        .unwrap();

    assert!(!first.reused_block);
    assert!(duplicate.reused_block);
    assert!(!distinct.reused_block);
    assert_eq!(
        cache.lookup("tenant-a", &[2]).unwrap().block.data(),
        &[1, 2, 3]
    );
    assert_eq!(
        cache.lookup("tenant-a", &[3]).unwrap().block.data(),
        &[1, 2, 4]
    );
    let stats = cache.stats();
    assert_eq!(stats.shared_payload_bytes, 3);
    assert_eq!(stats.private_payload_bytes, 3);
}

#[test]
fn identical_payloads_are_not_shared_across_tenants() {
    let cache = new_cache(16, 16);
    cache
        .insert("tenant-a", &[1], vec![5, 6, 7], None, false)
        .unwrap();
    let second = cache
        .insert("tenant-b", &[1], vec![5, 6, 7], None, false)
        .unwrap();

    assert!(!second.reused_block);
    let first_block = cache.lookup("tenant-a", &[1]).unwrap().block.clone();
    let second_block = cache.lookup("tenant-b", &[1]).unwrap().block.clone();
    assert!(!Arc::ptr_eq(&first_block, &second_block));
    assert_eq!(cache.stats().shared_payload_bytes, 0);
    assert_eq!(cache.stats().private_payload_bytes, 6);
}

#[test]
fn lookup_returns_the_deepest_cached_prefix() {
    let cache = new_cache(32, 32);
    cache
        .insert("tenant-a", &[11, 12], vec![1, 2], None, false)
        .unwrap();
    cache
        .insert("tenant-a", &[11, 12, 13, 14], vec![3, 4], None, false)
        .unwrap();

    let deep = cache.lookup("tenant-a", &[11, 12, 13, 14, 99]).unwrap();
    assert_eq!(deep.matched_tokens, 4);
    assert_eq!(deep.block.data(), &[3, 4]);

    let shallow = cache.lookup("tenant-a", &[11, 12, 99]).unwrap();
    assert_eq!(shallow.matched_tokens, 2);
    assert_eq!(shallow.block.data(), &[1, 2]);
}

#[test]
fn tenant_namespaces_are_isolated_and_leases_survive_eviction() {
    let cache = new_cache(4, 4);
    cache
        .insert("tenant-a", &[8, 9], vec![10, 11], None, false)
        .unwrap();
    cache
        .insert("tenant-b", &[8, 9], vec![20, 21], None, false)
        .unwrap();

    let held = cache.lookup("tenant-a", &[8, 9]).unwrap().block.clone();
    assert_eq!(
        cache.lookup("tenant-b", &[8, 9]).unwrap().block.data(),
        &[20, 21]
    );

    // Bounded insertion evicts tenant A's cache reference, while the lease keeps
    // the immutable state alive for its current consumer.
    cache
        .insert("tenant-c", &[1, 2], vec![30], None, false)
        .unwrap();
    assert_eq!(held.data(), &[10, 11]);
    assert_eq!(cache.stats().tenant_isolation_violations, 0);
}

#[test]
fn tenant_quota_and_pinning_are_enforced_with_accounted_causes() {
    let cache = new_cache(16, 4);
    cache
        .insert("tenant-a", &[1, 2, 3], vec![1], None, false)
        .unwrap();
    cache
        .insert("tenant-a", &[4, 5, 6], vec![2], None, false)
        .unwrap();

    assert!(cache.lookup("tenant-a", &[1, 2, 3]).is_none());
    assert!(cache.lookup("tenant-a", &[4, 5, 6]).is_some());
    assert_eq!(cache.stats().eviction_causes.tenant_quota, 1);

    let pinned_cache = new_cache(2, 4);
    pinned_cache
        .insert("tenant-a", &[1, 2], vec![9], None, true)
        .unwrap();
    assert!(pinned_cache
        .insert("tenant-b", &[3, 4], vec![8], None, false)
        .is_err());
    assert_eq!(pinned_cache.stats().resident_tokens, 2);
    assert_eq!(
        pinned_cache
            .lookup("tenant-a", &[1, 2])
            .unwrap()
            .block
            .data(),
        &[9]
    );
}

#[test]
fn payload_byte_capacity_evicts_entries_independently_of_token_capacity() {
    let cache = PrefixCache::new(CacheConfig {
        capacity_tokens: 32,
        capacity_bytes: 4,
        per_tenant_quota_tokens: 32,
        per_tenant_quota_bytes: 8,
        protected_capacity: 8,
    })
    .unwrap();
    cache
        .insert("tenant-a", &[1], vec![1, 2, 3], None, false)
        .unwrap();
    cache
        .insert("tenant-b", &[2], vec![4, 5, 6], None, false)
        .unwrap();

    assert!(cache.lookup("tenant-a", &[1]).is_none());
    assert!(cache.lookup("tenant-b", &[2]).is_some());
    assert_eq!(cache.stats().eviction_causes.capacity, 1);
}

#[test]
fn ttl_expiry_is_a_miss_and_is_removed_on_maintenance() {
    let cache = new_cache(16, 16);
    cache
        .insert("tenant-a", &[1, 2], vec![7], Some(Duration::ZERO), false)
        .unwrap();

    assert!(cache.lookup("tenant-a", &[1, 2]).is_none());
    cache
        .insert("tenant-a", &[3], vec![8], None, false)
        .unwrap();

    assert_eq!(cache.stats().eviction_causes.ttl, 1);
    assert_eq!(cache.stats().resident_tokens, 1);
}

#[test]
fn concurrent_readers_can_share_a_cache_and_block_lease() {
    let cache = Arc::new(new_cache(32, 32));
    cache
        .insert("tenant-a", &[1, 2, 3], vec![4, 5, 6], None, false)
        .unwrap();

    let readers: Vec<_> = (0..8)
        .map(|_| {
            let cache = Arc::clone(&cache);
            thread::spawn(move || {
                for _ in 0..100 {
                    let hit = cache.lookup("tenant-a", &[1, 2, 3, 4]).unwrap();
                    assert_eq!(hit.matched_tokens, 3);
                    assert_eq!(hit.block.data(), &[4, 5, 6]);
                }
            })
        })
        .collect();

    for reader in readers {
        reader.join().expect("reader thread completed");
    }
    assert_eq!(cache.stats().hits, 800);
}
