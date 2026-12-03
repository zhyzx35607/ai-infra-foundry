use dns_cache_policy_engine::{
    replay, CacheError, Config, DnsCache, DnsKey, ManualClock, Outcome, RecordSet,
};

fn key(name: &str) -> DnsKey {
    DnsKey::new(name, "A", "IN").unwrap()
}

fn positive(address: &str, ttl: u64) -> RecordSet {
    RecordSet::positive(vec![address.into()], ttl).unwrap()
}

#[test]
fn key_and_record_deserialization_preserve_validation_and_canonical_forms() {
    let key = DnsKey::new("WWW.Example.", "a", "in").unwrap();
    assert_eq!(key.name().as_str(), "www.example");
    assert_eq!(key.rr_type().as_str(), "A");
    assert_eq!(key.class().as_str(), "IN");
    assert_eq!(
        serde_json::to_value(&key).unwrap(),
        serde_json::json!({"name":"www.example","rr_type":"A","class":"IN"})
    );

    assert!(DnsKey::new("bad..name", "A", "IN").is_err());
    assert!(DnsKey::new("example", "A-B", "IN").is_err());
    assert!(DnsKey::new("example", "NSAP-PTR", "CLASS65000").is_ok());
    assert!(DnsKey::new("example", "TYPE65536", "IN").is_err());
    assert!(DnsKey::new("example", "A", "IN-BOGUS").is_err());
    assert!(serde_json::from_str::<DnsKey>(r#"{"name":"","rr_type":"A","class":"IN"}"#).is_err());
    assert!(serde_json::from_str::<RecordSet>(
        r#"{"kind":"positive","records":["192.0.2.1"],"ttl":0}"#
    )
    .is_err());
    assert!(serde_json::from_str::<RecordSet>(
        r#"{"kind":"negative","rcode":"SERVFAIL","soa_ttl":10,"soa_minimum":5}"#
    )
    .is_err());
    assert!(RecordSet::negative("NXDOMAIN", 0, 5).is_err());
}

#[test]
fn ttl_caps_negative_derivation_and_exact_expiration_boundary_are_enforced() {
    let config = Config {
        capacity: 4,
        max_ttl: 5,
        max_negative_ttl: 4,
    };
    let mut cache = DnsCache::new(ManualClock::new(0), config).unwrap();
    let positive_key = key("positive.example");
    assert_eq!(
        cache.insert(positive_key.clone(), positive("192.0.2.1", 50)),
        Outcome::Admitted
    );
    cache.advance(4);
    assert!(cache.lookup(&positive_key).is_some());
    cache.advance(1);
    assert!(cache.lookup(&positive_key).is_none());

    let negative_key = key("negative.example");
    assert_eq!(
        cache.insert(
            negative_key.clone(),
            RecordSet::negative("nxdomain", 12, 6).unwrap()
        ),
        Outcome::Admitted
    );
    cache.advance(3);
    assert!(cache.lookup(&negative_key).is_some());
    cache.advance(1);
    assert!(cache.lookup(&negative_key).is_none());
    assert_eq!(cache.occupancy(), 0);
    assert_eq!(cache.counters().expirations, 2);
    assert_eq!(cache.counters().hits, 2);
    assert_eq!(cache.counters().misses, 2);
}

#[test]
fn replacement_refreshes_the_value_and_same_tick_lru_is_deterministic() {
    let config = Config {
        capacity: 2,
        ..Config::default()
    };
    let mut cache = DnsCache::new(ManualClock::new(0), config).unwrap();
    let a = key("a.example");
    let b = key("b.example");
    let c = key("c.example");
    assert_eq!(
        cache.insert(a.clone(), positive("192.0.2.1", 30)),
        Outcome::Admitted
    );
    assert_eq!(
        cache.insert(b.clone(), positive("192.0.2.2", 30)),
        Outcome::Admitted
    );
    assert_eq!(
        cache.insert(a.clone(), positive("192.0.2.9", 30)),
        Outcome::Replaced
    );
    assert_eq!(cache.lookup(&a).unwrap().records().unwrap()[0], "192.0.2.9");
    assert_eq!(
        cache.insert(c.clone(), positive("192.0.2.3", 30)),
        Outcome::Admitted
    );
    assert!(cache.lookup(&a).is_some());
    assert!(cache.lookup(&b).is_none());
    assert!(cache.lookup(&c).is_some());
    assert_eq!(cache.counters().replacements, 1);
    assert_eq!(cache.counters().evictions, 1);
    assert_eq!(cache.counters().admissions, 3);
}

#[test]
fn replay_fixture_has_exact_boundary_capacity_and_counter_results() {
    let report = replay(
        include_str!("../fixtures/replay-boundaries.jsonl"),
        Config {
            capacity: 2,
            max_ttl: 10,
            max_negative_ttl: 4,
        },
    )
    .unwrap();
    assert_eq!(report.now, 6);
    assert_eq!(report.occupancy, 2);
    assert_eq!(report.counters.hits, 2);
    assert_eq!(report.counters.misses, 3);
    assert_eq!(report.counters.expirations, 2);
    assert_eq!(report.counters.admissions, 5);
    assert_eq!(report.counters.replacements, 0);
    assert_eq!(report.counters.rejections, 0);
    assert_eq!(report.counters.evictions, 1);
    assert_eq!(
        report.outcomes,
        vec![
            Outcome::Admitted,
            Outcome::Admitted,
            Outcome::Hit,
            Outcome::Miss,
            Outcome::Admitted,
            Outcome::Miss,
            Outcome::Hit,
            Outcome::Admitted,
            Outcome::Admitted,
            Outcome::Miss,
        ]
    );
}

#[test]
fn zero_capacity_is_a_counted_admission_rejection() -> Result<(), CacheError> {
    let mut cache = DnsCache::new(
        ManualClock::new(0),
        Config {
            capacity: 0,
            ..Config::default()
        },
    )?;
    assert_eq!(
        cache.insert(key("a.example"), positive("192.0.2.1", 1)),
        Outcome::Rejected
    );
    assert_eq!(cache.counters().rejections, 1);
    assert_eq!(cache.occupancy(), 0);
    Ok(())
}

#[test]
fn unrepresentable_expiration_is_rejected_at_the_clock_horizon() {
    let mut cache = DnsCache::new(
        ManualClock::new(u64::MAX - 1),
        Config {
            capacity: 1,
            ..Config::default()
        },
    )
    .unwrap();
    let entry = key("horizon.example");
    assert_eq!(
        cache.insert(entry.clone(), positive("192.0.2.1", 2)),
        Outcome::Rejected
    );
    assert_eq!(
        cache.insert(entry.clone(), positive("192.0.2.1", 1)),
        Outcome::Admitted
    );
    cache.advance(1);
    assert!(cache.lookup(&entry).is_none());
    assert_eq!(
        cache.insert(entry, positive("192.0.2.1", 1)),
        Outcome::Rejected
    );
    assert_eq!(cache.counters().expirations, 1);
    assert_eq!(cache.counters().rejections, 2);
}
