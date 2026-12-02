use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub fn run_cli(args: &[String], input: &str) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let trace: Trace = serde_json::from_str(input)?;
    let values = |flag: &str| -> Result<Option<Vec<String>>, Box<dyn std::error::Error>> {
        let mut found = Vec::new();
        let mut iter = args.iter();
        while let Some(arg) = iter.next() {
            if arg == flag {
                found.push(
                    iter.next()
                        .ok_or_else(|| format!("{flag} requires a value"))?
                        .clone(),
                );
            }
        }
        Ok((!found.is_empty()).then_some(found))
    };
    let capacities = values("--sweep-capacity")?
        .unwrap_or_else(|| {
            vec![args
                .windows(2)
                .find(|w| w[0] == "--capacity")
                .map(|w| w[1].clone())
                .unwrap_or_else(|| "1024".into())]
        })
        .into_iter()
        .map(|v| v.parse::<usize>().map_err(Into::into))
        .collect::<Result<Vec<_>, Box<dyn std::error::Error>>>()?;
    if capacities.is_empty() {
        return Err("capacity sweep requires at least one value".into());
    }
    let policies = values("--sweep-policy")?.unwrap_or_else(|| {
        vec![args
            .windows(2)
            .find(|w| w[0] == "--policy")
            .map(|w| w[1].clone())
            .unwrap_or_else(|| "both".into())]
    });
    let mut evictions = Vec::new();
    for policy in policies {
        match policy.as_str() {
            "lru" => evictions.push(Eviction::Lru),
            "fifo" => evictions.push(Eviction::Fifo),
            "both" => evictions.extend([Eviction::Lru, Eviction::Fifo]),
            _ => return Err("policy must be lru, fifo, or both".into()),
        }
    }
    if evictions.is_empty() {
        return Err("policy sweep requires at least one value".into());
    }
    let mut lines = Vec::new();
    for capacity in capacities {
        for &eviction in &evictions {
            let metrics = simulate(&trace, &Config { capacity, eviction });
            let name = match eviction {
                Eviction::Lru => "lru",
                Eviction::Fifo => "fifo",
            };
            lines.push(serde_json::to_string(&serde_json::json!({"schema_version":1,"policy":name,"capacity":capacity,"metrics":metrics}))?);
        }
    }
    Ok(lines)
}

#[cfg(test)]
mod cli_tests {
    use super::run_cli;

    #[test]
    fn emits_stable_jsonl_for_multiple_sweep_combinations() {
        let args = [
            "--sweep-capacity",
            "1",
            "--sweep-capacity",
            "2",
            "--sweep-policy",
            "lru",
            "--sweep-policy",
            "fifo",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
        let run = || run_cli(&args, r#"{"queries":[],"responses":[]}"#).unwrap();
        let rows = run();
        assert_eq!(rows, run());
        assert_eq!(
            rows.iter()
                .map(|line| {
                    let row: serde_json::Value = serde_json::from_str(line).unwrap();
                    (
                        row["schema_version"].as_u64().unwrap(),
                        row["capacity"].as_u64().unwrap(),
                        row["policy"].as_str().unwrap().to_owned(),
                    )
                })
                .collect::<Vec<_>>(),
            [
                (1, 1, "lru".into()),
                (1, 1, "fifo".into()),
                (1, 2, "lru".into()),
                (1, 2, "fifo".into())
            ]
        );
    }
}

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
