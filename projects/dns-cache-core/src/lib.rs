use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Mutex;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CacheKey {
    pub name: String,
    pub record_type: RecordType,
}
impl CacheKey {
    pub fn new(name: &str, record_type: RecordType) -> Result<Self, String> {
        let name = canonical_name(name)?;
        Ok(Self { name, record_type })
    }
}
pub fn canonical_name(name: &str) -> Result<String, String> {
    let trimmed = name.trim();
    let without_dot = trimmed.strip_suffix('.').unwrap_or(trimmed);
    if without_dot.is_empty()
        || without_dot.len() > 253
        || without_dot.split('.').any(|label| {
            label.is_empty()
                || label.len() > 63
                || label.starts_with('-')
                || label.ends_with('-')
                || !label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
    {
        return Err("invalid DNS name".into());
    }
    Ok(format!("{}.", without_dot.to_ascii_lowercase()))
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum RecordType {
    A,
    Aaaa,
    Cname,
    Mx,
    Txt,
    Ns,
    Ptr,
    Soa,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub name: String,
    pub record_type: RecordType,
    pub data: String,
    pub ttl: Duration,
}
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Response {
    pub records: Vec<Record>,
    pub negative: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Policy {
    pub max_entries: usize,
    pub max_ttl: Duration,
    pub negative_ttl: Duration,
    pub stale_while_revalidate: Duration,
    pub stale_if_error: Duration,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            max_entries: 1024,
            max_ttl: Duration::from_secs(86400),
            negative_ttl: Duration::from_secs(30),
            stale_while_revalidate: Duration::ZERO,
            stale_if_error: Duration::ZERO,
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Freshness {
    Fresh,
    StaleWhileRevalidate,
    StaleIfError,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheHit {
    pub response: Response,
    pub freshness: Freshness,
    pub age: Duration,
    pub remaining_ttl: Duration,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LookupMode {
    Normal,
    ResolverError,
}
#[derive(Clone)]
struct Entry {
    response: Response,
    inserted: Duration,
    expires: Duration,
    sequence: u64,
}
struct State {
    entries: HashMap<CacheKey, Entry>,
    sequence: u64,
}
pub struct DnsCache {
    policy: Policy,
    state: Mutex<State>,
}
impl DnsCache {
    pub fn new(policy: Policy) -> Result<Self, String> {
        if policy.max_entries == 0 {
            return Err("max_entries must be positive".into());
        }
        Ok(Self {
            policy,
            state: Mutex::new(State {
                entries: HashMap::new(),
                sequence: 0,
            }),
        })
    }
    pub fn insert(&self, key: CacheKey, mut response: Response, now: Duration) {
        for record in &mut response.records {
            record.name = canonical_name(&record.name).unwrap_or_else(|_| key.name.clone());
            record.ttl = record.ttl.min(self.policy.max_ttl);
        }
        let ttl = if response.negative {
            self.policy.negative_ttl
        } else {
            response
                .records
                .iter()
                .map(|r| r.ttl)
                .min()
                .unwrap_or(Duration::ZERO)
                .min(self.policy.max_ttl)
        };
        let expires = now.saturating_add(ttl);
        let mut state = self.state.lock().expect("cache mutex poisoned");
        state.sequence = state.sequence.saturating_add(1);
        let sequence = state.sequence;
        state.entries.insert(
            key,
            Entry {
                response,
                inserted: now,
                expires,
                sequence,
            },
        );
        while state.entries.len() > self.policy.max_entries {
            let victim = state
                .entries
                .iter()
                .min_by_key(|(_, entry)| (entry.inserted, entry.sequence))
                .map(|(key, _)| key.clone());
            if let Some(key) = victim {
                state.entries.remove(&key);
            }
        }
    }
    pub fn lookup(&self, key: &CacheKey, now: Duration, mode: LookupMode) -> Option<CacheHit> {
        let mut state = self.state.lock().expect("cache mutex poisoned");
        let entry = state.entries.get(key)?.clone();
        if now < entry.expires {
            return Some(CacheHit {
                response: entry.response,
                freshness: Freshness::Fresh,
                age: now.saturating_sub(entry.inserted),
                remaining_ttl: entry.expires.saturating_sub(now),
            });
        }
        let age = now.saturating_sub(entry.inserted);
        let stale_age = now.saturating_sub(entry.expires);
        let freshness = match mode {
            LookupMode::Normal if stale_age <= self.policy.stale_while_revalidate => {
                Some(Freshness::StaleWhileRevalidate)
            }
            LookupMode::ResolverError if stale_age <= self.policy.stale_if_error => {
                Some(Freshness::StaleIfError)
            }
            _ => None,
        };
        if let Some(freshness) = freshness {
            return Some(CacheHit {
                response: entry.response,
                freshness,
                age,
                remaining_ttl: Duration::ZERO,
            });
        }
        state.entries.remove(key);
        None
    }
    pub fn len(&self) -> usize {
        self.state
            .lock()
            .expect("cache mutex poisoned")
            .entries
            .len()
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn key(n: &str) -> CacheKey {
        CacheKey::new(n, RecordType::A).unwrap()
    }
    fn response(ttl: u64, negative: bool) -> Response {
        Response {
            records: vec![Record {
                name: "EXAMPLE.com".into(),
                record_type: RecordType::A,
                data: "192.0.2.1".into(),
                ttl: Duration::from_secs(ttl),
            }],
            negative,
        }
    }
    #[test]
    fn canonical_ttl_negative_and_stale_boundaries() {
        let cache = DnsCache::new(Policy {
            max_entries: 4,
            negative_ttl: Duration::from_secs(2),
            stale_while_revalidate: Duration::from_secs(3),
            stale_if_error: Duration::from_secs(5),
            ..Policy::default()
        })
        .unwrap();
        let k = key("Example.COM.");
        cache.insert(k.clone(), response(2, false), Duration::ZERO);
        assert_eq!(
            cache
                .lookup(&k, Duration::from_secs(2), LookupMode::Normal)
                .unwrap()
                .freshness,
            Freshness::StaleWhileRevalidate
        );
        assert_eq!(
            cache.lookup(&k, Duration::from_secs(6), LookupMode::Normal),
            None
        );
        cache.insert(k.clone(), response(99, true), Duration::from_secs(10));
        assert_eq!(
            cache
                .lookup(&k, Duration::from_secs(12), LookupMode::ResolverError)
                .unwrap()
                .freshness,
            Freshness::StaleIfError
        );
    }
    #[test]
    fn bounded_eviction_and_concurrent_updates() {
        let cache = std::sync::Arc::new(
            DnsCache::new(Policy {
                max_entries: 2,
                ..Policy::default()
            })
            .unwrap(),
        );
        cache.insert(key("a.test"), response(10, false), Duration::ZERO);
        cache.insert(key("b.test"), response(10, false), Duration::from_secs(1));
        cache.insert(key("c.test"), response(10, false), Duration::from_secs(2));
        assert_eq!(cache.len(), 2);
        assert!(cache
            .lookup(&key("a.test"), Duration::from_secs(2), LookupMode::Normal)
            .is_none());
        let threads: Vec<_> = (0..8)
            .map(|i| {
                let cache = cache.clone();
                std::thread::spawn(move || {
                    let k = key(&format!("n{i}.test"));
                    for j in 0..100 {
                        cache.insert(k.clone(), response(10, false), Duration::from_secs(j));
                        let _ = cache.lookup(&k, Duration::from_secs(j), LookupMode::Normal);
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        assert!(cache.len() <= 2);
    }
}
