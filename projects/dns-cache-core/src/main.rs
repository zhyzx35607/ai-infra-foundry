use dns_cache_core::{CacheKey, DnsCache, LookupMode, Policy, Record, RecordType, Response};
use std::time::Duration;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cache = DnsCache::new(Policy {
        max_entries: 2,
        negative_ttl: Duration::from_secs(2),
        stale_while_revalidate: Duration::from_secs(3),
        stale_if_error: Duration::from_secs(5),
        ..Policy::default()
    })?;
    let key = CacheKey::new("Example.COM", RecordType::A)?;
    cache.insert(
        key.clone(),
        Response {
            records: vec![Record {
                name: "example.com".into(),
                record_type: RecordType::A,
                data: "192.0.2.10".into(),
                ttl: Duration::from_secs(4),
            }],
            negative: false,
        },
        Duration::ZERO,
    );
    for second in [0, 4, 7, 9] {
        let hit = cache.lookup(&key, Duration::from_secs(second), LookupMode::Normal);
        println!(
            "t={second}s {}",
            serde_json::to_string(&hit.map(|h| (
                h.freshness,
                h.age.as_secs(),
                h.remaining_ttl.as_secs()
            )))?
        );
    }
    Ok(())
}
