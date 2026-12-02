use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash, Serialize, Deserialize)]
pub struct DnsKey {
    pub name: String,
    pub rr_type: String,
    pub class: String,
}

impl DnsKey {
    pub fn new(
        name: impl Into<String>,
        rr_type: impl Into<String>,
        class: impl Into<String>,
    ) -> Result<Self, CacheError> {
        let key = Self {
            name: name.into(),
            rr_type: rr_type.into(),
            class: class.into(),
        };
        if key.name.trim().is_empty()
            || key.rr_type.trim().is_empty()
            || key.class.trim().is_empty()
        {
            return Err(CacheError("DNS key fields must be non-empty".into()));
        }
        Ok(key)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RecordSet {
    Positive {
        records: Vec<String>,
        ttl: u64,
    },
    Negative {
        rcode: String,
        soa_ttl: u64,
        soa_minimum: u64,
    },
}

impl RecordSet {
    pub fn positive(records: Vec<String>, ttl: u64) -> Result<Self, CacheError> {
        if ttl == 0 || records.is_empty() || records.iter().any(|r| r.trim().is_empty()) {
            return Err(CacheError(
                "positive record sets require records and a positive TTL".into(),
            ));
        }
        Ok(Self::Positive { records, ttl })
    }

    pub fn negative(
        rcode: impl Into<String>,
        soa_ttl: u64,
        soa_minimum: u64,
    ) -> Result<Self, CacheError> {
        let rcode = rcode.into();
        if rcode.trim().is_empty() || soa_ttl == 0 || soa_minimum == 0 {
            return Err(CacheError(
                "negative responses require an rcode and positive SOA lifetimes".into(),
            ));
        }
        Ok(Self::Negative {
            rcode,
            soa_ttl,
            soa_minimum,
        })
    }

    fn lifetime(&self, max_ttl: u64, max_negative_ttl: u64) -> u64 {
        match self {
            Self::Positive { ttl, .. } => (*ttl).min(max_ttl),
            Self::Negative {
                soa_ttl,
                soa_minimum,
                ..
            } => (*soa_ttl).min(*soa_minimum).min(max_negative_ttl),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CacheError(pub String);
impl fmt::Display for CacheError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for CacheError {}

pub trait Clock {
    fn now(&self) -> u64;
}
#[derive(Clone, Debug)]
pub struct ManualClock {
    now: u64,
}
impl ManualClock {
    pub fn new(now: u64) -> Self {
        Self { now }
    }
    pub fn advance(&mut self, delta: u64) {
        self.now = self.now.saturating_add(delta);
    }
}
impl Clock for ManualClock {
    fn now(&self) -> u64 {
        self.now
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub capacity: usize,
    pub max_ttl: u64,
    pub max_negative_ttl: u64,
}
impl Default for Config {
    fn default() -> Self {
        Self {
            capacity: 1024,
            max_ttl: 86_400,
            max_negative_ttl: 3_600,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Hit,
    Miss,
    Expired,
    Admitted,
    Replaced,
    Rejected,
    Evicted,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Counters {
    pub hits: u64,
    pub misses: u64,
    pub expirations: u64,
    pub admissions: u64,
    pub replacements: u64,
    pub rejections: u64,
    pub evictions: u64,
}

#[derive(Clone)]
struct Entry {
    value: RecordSet,
    expires_at: u64,
    inserted_at: u64,
    last_used: u64,
}

pub struct DnsCache<C: Clock> {
    clock: C,
    config: Config,
    entries: BTreeMap<DnsKey, Entry>,
    counters: Counters,
}
impl<C: Clock> DnsCache<C> {
    pub fn new(clock: C, config: Config) -> Result<Self, CacheError> {
        if config.max_ttl == 0 || config.max_negative_ttl == 0 {
            return Err(CacheError("TTL caps must be positive".into()));
        }
        Ok(Self {
            clock,
            config,
            entries: BTreeMap::new(),
            counters: Counters::default(),
        })
    }
    pub fn lookup(&mut self, key: &DnsKey) -> Option<&RecordSet> {
        let now = self.clock.now();
        let expired = self.entries.get(key).is_some_and(|e| now >= e.expires_at);
        if expired {
            self.entries.remove(key);
            self.counters.expirations += 1;
        }
        match self.entries.get_mut(key) {
            Some(entry) => {
                entry.last_used = now;
                self.counters.hits += 1;
                Some(&entry.value)
            }
            None => {
                self.counters.misses += 1;
                None
            }
        }
    }
    pub fn insert(&mut self, key: DnsKey, value: RecordSet) -> Outcome {
        let now = self.clock.now();
        let lifetime = value.lifetime(self.config.max_ttl, self.config.max_negative_ttl);
        if lifetime == 0 || self.config.capacity == 0 {
            self.counters.rejections += 1;
            return Outcome::Rejected;
        }
        let expires_at = now.saturating_add(lifetime);
        if let Some(entry) = self.entries.get_mut(&key) {
            *entry = Entry {
                value,
                expires_at,
                inserted_at: now,
                last_used: now,
            };
            self.counters.replacements += 1;
            return Outcome::Replaced;
        }
        if self.entries.len() >= self.config.capacity {
            let victim = self
                .entries
                .iter()
                .min_by_key(|(_, e)| (e.last_used, e.inserted_at))
                .map(|(k, _)| k.clone());
            if let Some(victim) = victim {
                self.entries.remove(&victim);
                self.counters.evictions += 1;
            }
        }
        self.entries.insert(
            key,
            Entry {
                value,
                expires_at,
                inserted_at: now,
                last_used: now,
            },
        );
        self.counters.admissions += 1;
        Outcome::Admitted
    }
    pub fn occupancy(&self) -> usize {
        self.entries.len()
    }
    pub fn counters(&self) -> &Counters {
        &self.counters
    }
    pub fn now(&self) -> u64 {
        self.clock.now()
    }
    pub fn advance(&mut self, delta: u64)
    where
        C: AdvanceClock,
    {
        self.clock.advance(delta);
    }
}
pub trait AdvanceClock {
    fn advance(&mut self, delta: u64);
}
impl AdvanceClock for ManualClock {
    fn advance(&mut self, delta: u64) {
        ManualClock::advance(self, delta);
    }
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
enum WorkloadEvent {
    Advance { by: u64 },
    Lookup { key: DnsKey },
    Insert { key: DnsKey, value: RecordSet },
}

#[derive(Serialize)]
struct ReplayReport {
    now: u64,
    occupancy: usize,
    counters: Counters,
    outcomes: Vec<Outcome>,
}

pub fn replay_jsonl(input: &str, config: Config) -> Result<String, Box<dyn std::error::Error>> {
    let clock = ManualClock::new(0);
    let mut cache = DnsCache::new(clock, config)?;
    let mut outcomes = Vec::new();
    for (line_no, line) in input.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let event: WorkloadEvent =
            serde_json::from_str(line).map_err(|e| format!("line {}: {e}", line_no + 1))?;
        match event {
            WorkloadEvent::Advance { by } => cache.advance(by),
            WorkloadEvent::Lookup { key } => outcomes.push(if cache.lookup(&key).is_some() {
                Outcome::Hit
            } else {
                Outcome::Miss
            }),
            WorkloadEvent::Insert { key, value } => outcomes.push(cache.insert(key, value)),
        }
    }
    Ok(serde_json::to_string(&ReplayReport {
        now: cache.now(),
        occupancy: cache.occupancy(),
        counters: cache.counters().clone(),
        outcomes,
    })?)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(n: &str) -> DnsKey {
        DnsKey::new(n, "A", "IN").unwrap()
    }
    #[test]
    fn ttl_boundary_negative_derivation_replacement_and_capacity_are_deterministic() {
        let mut c = DnsCache::new(
            ManualClock::new(0),
            Config {
                capacity: 1,
                max_ttl: 20,
                max_negative_ttl: 5,
            },
        )
        .unwrap();
        assert_eq!(
            c.insert(
                key("a"),
                RecordSet::positive(vec!["192.0.2.1".into()], 10).unwrap()
            ),
            Outcome::Admitted
        );
        c.advance(9);
        assert!(c.lookup(&key("a")).is_some());
        assert_eq!(
            c.insert(key("a"), RecordSet::negative("NXDOMAIN", 8, 3).unwrap()),
            Outcome::Replaced
        );
        c.advance(3);
        assert!(c.lookup(&key("a")).is_none());
        assert_eq!(
            c.insert(
                key("b"),
                RecordSet::positive(vec!["192.0.2.2".into()], 99).unwrap()
            ),
            Outcome::Admitted
        );
        assert_eq!(
            c.counters(),
            &Counters {
                hits: 1,
                misses: 1,
                expirations: 1,
                admissions: 2,
                replacements: 1,
                rejections: 0,
                evictions: 0
            }
        );
    }
    #[test]
    fn full_capacity_evicts_lru_and_jsonl_replay_reports_accounting() {
        let input = r#"{"op":"insert","key":{"name":"a","rr_type":"A","class":"IN"},"value":{"kind":"positive","records":["192.0.2.1"],"ttl":2}}
{"op":"insert","key":{"name":"b","rr_type":"A","class":"IN"},"value":{"kind":"positive","records":["192.0.2.2"],"ttl":3}}
{"op":"advance","by":2}
{"op":"lookup","key":{"name":"a","rr_type":"A","class":"IN"}}
{"op":"lookup","key":{"name":"b","rr_type":"A","class":"IN"}}"#;
        let report: serde_json::Value = serde_json::from_str(
            &replay_jsonl(
                input,
                Config {
                    capacity: 2,
                    max_ttl: 30,
                    max_negative_ttl: 10,
                },
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            report["outcomes"],
            serde_json::json!(["admitted", "admitted", "miss", "hit"])
        );
        assert_eq!(report["counters"]["expirations"], 1);
        assert_eq!(report["occupancy"], 1);
    }
    #[test]
    fn rejects_invalid_record_sets_and_zero_capacity() {
        assert!(RecordSet::positive(vec![], 1).is_err());
        let mut c = DnsCache::new(
            ManualClock::new(0),
            Config {
                capacity: 0,
                ..Config::default()
            },
        )
        .unwrap();
        assert_eq!(
            c.insert(key("a"), RecordSet::positive(vec!["x".into()], 1).unwrap()),
            Outcome::Rejected
        );
    }
}
