use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap, VecDeque};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Scenario {
    pub seed: u64,
    pub duration_ms: u64,
    pub max_events: usize,
    pub services: Vec<Service>,
    pub dependencies: Vec<Dependency>,
    pub arrivals: Vec<Arrival>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Service {
    pub name: String,
    pub capacity_per_ms: f64,
    pub queue_limit: usize,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dependency {
    pub caller: String,
    pub callee: String,
    pub policy: RetryPolicy,
    pub latency_ms: u64,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetryPolicy {
    pub max_retries: u32,
    pub timeout_ms: u64,
    pub backoff_ms: u64,
    pub max_backoff_ms: u64,
    pub jitter_percent: u8,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Arrival {
    pub service: String,
    pub at_ms: u64,
    pub requests: u64,
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ServiceMetrics {
    pub offered: u64,
    pub completed: u64,
    pub dropped: u64,
    pub timed_out: u64,
    pub retries: u64,
    pub peak_queue: usize,
    pub overload_at_ms: Option<u64>,
    pub amplification: f64,
}
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Report {
    pub seed: u64,
    pub events_processed: usize,
    pub services: BTreeMap<String, ServiceMetrics>,
    pub earliest_overload_ms: Option<u64>,
    pub propagation_path: Vec<String>,
}
#[derive(Clone, Debug)]
enum EventKind {
    Request {
        service: String,
        origin: String,
        attempt: u32,
    },
    Finish {
        service: String,
        origin: String,
        attempt: u32,
    },
}
#[derive(Clone, Debug)]
struct Event {
    at: u64,
    serial: u64,
    kind: EventKind,
}
impl PartialEq for Event {
    fn eq(&self, o: &Self) -> bool {
        self.at == o.at && self.serial == o.serial
    }
}
impl Eq for Event {}
impl PartialOrd for Event {
    fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(o))
    }
}
impl Ord for Event {
    fn cmp(&self, o: &Self) -> std::cmp::Ordering {
        self.at.cmp(&o.at).then(self.serial.cmp(&o.serial))
    }
}

impl Scenario {
    pub fn validate(&self) -> Result<(), String> {
        if self.duration_ms == 0 || self.max_events == 0 {
            return Err("duration_ms and max_events must be positive".into());
        }
        let mut names = BTreeMap::new();
        for s in &self.services {
            if s.name.is_empty()
                || !s.capacity_per_ms.is_finite()
                || s.capacity_per_ms <= 0.0
                || s.queue_limit == 0
            {
                return Err(format!("invalid service {}", s.name));
            }
            if names.insert(s.name.as_str(), ()).is_some() {
                return Err(format!("duplicate service {}", s.name));
            }
        }
        let mut graph: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for d in &self.dependencies {
            if !names.contains_key(d.caller.as_str()) || !names.contains_key(d.callee.as_str()) {
                return Err(format!(
                    "unknown dependency endpoint {} -> {}",
                    d.caller, d.callee
                ));
            }
            if d.caller == d.callee {
                return Err("dependency cycles are not allowed".into());
            }
            if d.policy.timeout_ms == 0
                || d.policy.backoff_ms == 0
                || d.policy.max_backoff_ms < d.policy.backoff_ms
                || d.policy.jitter_percent > 100
                || d.policy.max_retries > 100
            {
                return Err("invalid retry policy limits".into());
            }
            graph.entry(&d.caller).or_default().push(&d.callee);
        }
        fn visit<'a>(
            n: &'a str,
            g: &BTreeMap<&'a str, Vec<&'a str>>,
            temp: &mut Vec<&'a str>,
            done: &mut Vec<&'a str>,
        ) -> bool {
            if done.contains(&n) {
                return true;
            }
            if temp.contains(&n) {
                return false;
            }
            temp.push(n);
            if let Some(es) = g.get(n) {
                for e in es {
                    if !visit(e, g, temp, done) {
                        return false;
                    }
                }
            }
            temp.pop();
            done.push(n);
            true
        }
        let mut temp = vec![];
        let mut done = vec![];
        for n in names.keys() {
            if !visit(n, &graph, &mut temp, &mut done) {
                return Err("dependency cycles are not allowed".into());
            }
        }
        for a in &self.arrivals {
            if !names.contains_key(a.service.as_str())
                || a.at_ms >= self.duration_ms
                || a.requests == 0
            {
                return Err("invalid arrival".into());
            }
        }
        Ok(())
    }
}
fn jitter(seed: u64, serial: u64, pct: u8, base: u64) -> u64 {
    if pct == 0 {
        return base;
    }
    let mut x = seed ^ serial.wrapping_mul(0x9e3779b97f4a7c15);
    x ^= x >> 30;
    x = x.wrapping_mul(0xbf58476d1ce4e5b9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94d049bb133111eb);
    x ^= x >> 31;
    let span = (base.saturating_mul(pct as u64) / 100).max(1);
    let width = span.saturating_mul(2).saturating_add(1);
    base.saturating_add(x % width).saturating_sub(span)
}
pub fn simulate(s: &Scenario) -> Result<Report, String> {
    s.validate()?;
    let mut queue: BinaryHeap<Reverse<Event>> = BinaryHeap::new();
    let mut serial = 0u64;
    let mut metrics: BTreeMap<String, ServiceMetrics> = s
        .services
        .iter()
        .map(|v| {
            (
                v.name.clone(),
                ServiceMetrics {
                    offered: 0,
                    completed: 0,
                    dropped: 0,
                    timed_out: 0,
                    retries: 0,
                    peak_queue: 0,
                    overload_at_ms: None,
                    amplification: 0.0,
                },
            )
        })
        .collect();
    let mut pending: BTreeMap<String, VecDeque<(u64, String, u32)>> = BTreeMap::new();
    let mut busy: BTreeMap<String, u64> = BTreeMap::new();
    let mut deps: BTreeMap<&str, &Dependency> = BTreeMap::new();
    for d in &s.dependencies {
        deps.insert(&d.caller, d);
    }
    for a in &s.arrivals {
        for _ in 0..a.requests {
            queue.push(Reverse(Event {
                at: a.at_ms,
                serial,
                kind: EventKind::Request {
                    service: a.service.clone(),
                    origin: a.service.clone(),
                    attempt: 0,
                },
            }));
            serial += 1;
        }
    }
    let mut processed = 0;
    let mut overloads: Vec<(u64, String, String)> = vec![];
    while let Some(Reverse(ev)) = queue.pop() {
        if ev.at >= s.duration_ms {
            break;
        }
        processed += 1;
        if processed > s.max_events {
            return Err(format!("event limit {} exceeded", s.max_events));
        }
        match ev.kind {
            EventKind::Request {
                service,
                origin,
                attempt,
            } => {
                let m = metrics.get_mut(&service).unwrap();
                m.offered += 1;
                let service_spec = s.services.iter().find(|x| x.name == service).unwrap();
                let cap = service_spec.capacity_per_ms;
                let next = busy.get(&service).copied().unwrap_or(ev.at).max(ev.at);
                let wait = next.saturating_sub(ev.at);
                if wait as f64 > cap.recip() * service_spec.queue_limit as f64 {
                    m.dropped += 1;
                    continue;
                }
                m.peak_queue = m.peak_queue.max((wait as f64 * cap).ceil() as usize);
                if wait > 0 && m.overload_at_ms.is_none() {
                    m.overload_at_ms = Some(ev.at);
                    overloads.push((ev.at, service.clone(), origin.clone()));
                }
                let service_time = (1.0 / cap).ceil() as u64;
                let finish = next.saturating_add(service_time);
                busy.insert(service.clone(), finish);
                pending.entry(service.clone()).or_default().push_back((
                    ev.at,
                    origin.clone(),
                    attempt,
                ));
                queue.push(Reverse(Event {
                    at: finish,
                    serial,
                    kind: EventKind::Finish {
                        service,
                        origin,
                        attempt,
                    },
                }));
                serial += 1;
            }
            EventKind::Finish {
                service,
                origin,
                attempt,
            } => {
                if let Some(m) = metrics.get_mut(&service) {
                    m.completed += 1;
                }
                if let Some(d) = deps.get(service.as_str()) {
                    let service_start = busy.get(&service).copied().unwrap_or(ev.at).min(ev.at);
                    let waited = ev.at.saturating_sub(service_start);
                    let fail = d.latency_ms.saturating_add(waited) > d.policy.timeout_ms;
                    let retry = fail && attempt < d.policy.max_retries;
                    let delay = jitter(
                        s.seed,
                        serial,
                        d.policy.jitter_percent,
                        d.policy.backoff_ms.saturating_mul(1u64 << attempt.min(20)),
                    )
                    .min(d.policy.max_backoff_ms);
                    if retry {
                        if let Some(m) = metrics.get_mut(&service) {
                            m.retries += 1;
                        }
                        queue.push(Reverse(Event {
                            at: ev.at.saturating_add(delay),
                            serial,
                            kind: EventKind::Request {
                                service: service.clone(),
                                origin: origin.clone(),
                                attempt: attempt + 1,
                            },
                        }));
                        serial += 1;
                    } else if fail {
                        if let Some(m) = metrics.get_mut(&service) {
                            m.timed_out += 1;
                        }
                    } else {
                        queue.push(Reverse(Event {
                            at: ev.at.saturating_add(d.latency_ms),
                            serial,
                            kind: EventKind::Request {
                                service: d.callee.clone(),
                                origin,
                                attempt: 0,
                            },
                        }));
                        serial += 1;
                    }
                }
            }
        }
    }
    for m in metrics.values_mut() {
        m.amplification = if m.offered > 0 {
            (m.retries as f64 + m.offered as f64) / m.offered as f64
        } else {
            1.0
        }
    }
    overloads.sort_by_key(|item| item.0);
    let first = overloads.first().cloned();
    let path = first
        .map(|(_, svc, root)| {
            let mut path = vec![root.clone()];
            if root != svc {
                let mut cursor = root.as_str();
                let mut seen = vec![cursor];
                while cursor != svc {
                    let Some(edge) = deps.get(cursor) else { break };
                    if seen.contains(&edge.callee.as_str()) {
                        break;
                    }
                    path.push(edge.callee.clone());
                    cursor = &edge.callee;
                    seen.push(cursor);
                }
            }
            path
        })
        .unwrap_or_default();
    Ok(Report {
        seed: s.seed,
        events_processed: processed,
        services: metrics,
        earliest_overload_ms: overloads.iter().map(|x| x.0).min(),
        propagation_path: path,
    })
}
