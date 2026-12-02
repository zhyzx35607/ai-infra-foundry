use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Answer {
    Positive { value: String },
    Negative { rcode: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Query {
    pub at: u64,
    pub name: String,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Response {
    pub at: u64,
    pub name: String,
    pub answer: Answer,
    pub ttl: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Trace {
    pub queries: Vec<Query>,
    pub responses: Vec<Response>,
}
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Eviction {
    Lru,
    Fifo,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Config {
    pub capacity: usize,
    pub eviction: Eviction,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct Metrics {
    pub queries: u64,
    pub hits: u64,
    pub misses: u64,
    pub upstream_queries: u64,
    pub coalesced: u64,
    pub stale_served: u64,
    pub evictions: u64,
    pub avg_latency: f64,
    pub p95_latency: u64,
    pub amplification: f64,
    pub eviction_rate: f64,
}

#[derive(Clone)]
struct Entry {
    answer: Answer,
    expires: u64,
    inserted: u64,
    used: u64,
}
#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
enum EventKind {
    Query,
    Response,
}
struct Event {
    at: u64,
    kind: EventKind,
    seq: usize,
    data: EventData,
}
enum EventData {
    Query(String),
    Response(Response),
}

pub fn simulate(trace: &Trace, config: &Config) -> Metrics {
    let mut events = Vec::new();
    let mut seq = 0;
    for q in &trace.queries {
        events.push(Event {
            at: q.at,
            kind: EventKind::Query,
            seq,
            data: EventData::Query(q.name.clone()),
        });
        seq += 1;
    }
    for r in &trace.responses {
        events.push(Event {
            at: r.at,
            kind: EventKind::Response,
            seq,
            data: EventData::Response(r.clone()),
        });
        seq += 1;
    }
    events.sort_by_key(|e| (e.at, e.kind, e.seq));
    let mut cache: HashMap<String, Entry> = HashMap::new();
    let mut pending: BTreeMap<String, u64> = BTreeMap::new();
    let mut metrics = Metrics::default();
    let mut latencies = Vec::new();
    for e in events {
        match e.data {
            EventData::Query(name) => {
                metrics.queries += 1;
                if let Some(entry) = cache.get_mut(&name) {
                    if e.at < entry.expires {
                        let _answer = &entry.answer;
                        metrics.hits += 1;
                        entry.used = e.at;
                        latencies.push(1);
                    } else {
                        metrics.misses += 1;
                        cache.remove(&name);
                        pending.insert(name, e.at);
                        metrics.upstream_queries += 1;
                        latencies.push(10);
                    }
                } else if pending.insert(name.clone(), e.at).is_some() {
                    metrics.misses += 1;
                    metrics.coalesced += 1;
                    latencies.push(2);
                } else {
                    metrics.misses += 1;
                    metrics.upstream_queries += 1;
                    latencies.push(10);
                }
            }
            EventData::Response(r) => {
                pending.remove(&r.name);
                if r.ttl == 0 || config.capacity == 0 {
                    continue;
                }
                if cache.len() >= config.capacity && !cache.contains_key(&r.name) {
                    let victim = cache
                        .iter()
                        .min_by_key(|(_, v)| match config.eviction {
                            Eviction::Lru => (v.used, v.inserted),
                            Eviction::Fifo => (v.inserted, v.inserted),
                        })
                        .map(|(k, _)| k.clone());
                    if let Some(k) = victim {
                        cache.remove(&k);
                        metrics.evictions += 1;
                    }
                }
                cache.insert(
                    r.name,
                    Entry {
                        answer: r.answer,
                        expires: e.at.saturating_add(r.ttl),
                        inserted: e.at,
                        used: e.at,
                    },
                );
            }
        }
    }
    latencies.sort_unstable();
    metrics.avg_latency = if latencies.is_empty() {
        0.0
    } else {
        latencies.iter().sum::<u64>() as f64 / latencies.len() as f64
    };
    metrics.p95_latency = latencies
        .get((latencies.len() * 95).div_ceil(100).saturating_sub(1))
        .copied()
        .unwrap_or(0);
    metrics.amplification = if metrics.queries == 0 {
        0.0
    } else {
        metrics.upstream_queries as f64 / metrics.queries as f64
    };
    metrics.eviction_rate = if metrics.queries == 0 {
        0.0
    } else {
        metrics.evictions as f64 / metrics.queries as f64
    };
    metrics
}

pub fn seeded_trace(seed: u64, count: usize, names: usize) -> Trace {
    let mut state = seed.max(1);
    let mut queries = Vec::new();
    let mut responses = Vec::new();
    let mut outstanding = BTreeSet::new();
    for i in 0..count {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let name = format!("host{}.example", state % names.max(1) as u64);
        let at = (i as u64) / 3;
        queries.push(Query {
            at,
            name: name.clone(),
        });
        if outstanding.insert(name.clone()) {
            responses.push(Response {
                at: at + 1,
                name,
                answer: Answer::Positive {
                    value: "192.0.2.1".into(),
                },
                ttl: 5,
            });
        }
    }
    Trace { queries, responses }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ttl_boundary_and_negative_cache() {
        let t = Trace {
            queries: vec![
                Query {
                    at: 0,
                    name: "x".into(),
                },
                Query {
                    at: 2,
                    name: "x".into(),
                },
                Query {
                    at: 3,
                    name: "x".into(),
                },
            ],
            responses: vec![Response {
                at: 1,
                name: "x".into(),
                answer: Answer::Negative {
                    rcode: "NXDOMAIN".into(),
                },
                ttl: 2,
            }],
        };
        let m = simulate(
            &t,
            &Config {
                capacity: 1,
                eviction: Eviction::Lru,
            },
        );
        assert_eq!((m.hits, m.misses, m.upstream_queries), (1, 2, 2));
    }
    #[test]
    fn identical_burst_coalesces_and_is_repeatable() {
        let t = seeded_trace(42, 60, 4);
        let c = Config {
            capacity: 3,
            eviction: Eviction::Lru,
        };
        let a = simulate(&t, &c);
        assert_eq!(a, simulate(&t, &c));
        assert!(a.coalesced > 0);
    }
    #[test]
    fn capacity_evicts() {
        let t = Trace {
            queries: vec![],
            responses: vec![
                Response {
                    at: 0,
                    name: "a".into(),
                    answer: Answer::Positive { value: "a".into() },
                    ttl: 8,
                },
                Response {
                    at: 1,
                    name: "b".into(),
                    answer: Answer::Positive { value: "b".into() },
                    ttl: 8,
                },
            ],
        };
        assert_eq!(
            simulate(
                &t,
                &Config {
                    capacity: 1,
                    eviction: Eviction::Fifo
                }
            )
            .evictions,
            1
        );
    }
}
