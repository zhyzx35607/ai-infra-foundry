use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;

const MAX_ENDPOINTS: usize = 256;
const MAX_EVENTS: usize = 1_000_000;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Strategy {
    RoundRobin,
    LeastRequest,
    WeightedLatency,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Endpoint {
    pub id: String,
    #[serde(default = "one")]
    pub weight: u32,
    #[serde(default = "yes")]
    pub healthy: bool,
    #[serde(default = "yes")]
    pub ready: bool,
    #[serde(default = "one_ms")]
    pub latency_ms: u64,
}
fn one() -> u32 {
    1
}
fn one_ms() -> u64 {
    1
}
fn yes() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Event {
    Request {
        at_ms: u64,
        id: String,
        #[serde(default)]
        max_retries: u32,
        #[serde(default)]
        retry_delay_ms: u64,
    },
    Health {
        at_ms: u64,
        endpoint: String,
        healthy: bool,
    },
    Latency {
        at_ms: u64,
        endpoint: String,
        latency_ms: u64,
    },
    Readiness {
        at_ms: u64,
        endpoint: String,
        ready: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Scenario {
    pub seed: u64,
    pub strategy: Strategy,
    pub endpoints: Vec<Endpoint>,
    pub events: Vec<Event>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EndpointReport {
    pub requests: usize,
    pub retries: usize,
    pub in_flight_peak: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Report {
    pub seed: u64,
    pub strategy: Strategy,
    pub requests: usize,
    pub completed: usize,
    pub unavailable: usize,
    pub retries: usize,
    pub retry_attempts: BTreeMap<String, usize>,
    pub latency_p50_ms: u64,
    pub latency_p95_ms: u64,
    pub latency_p99_ms: u64,
    pub endpoints: BTreeMap<String, EndpointReport>,
}

#[derive(Debug)]
struct Runtime {
    spec: Endpoint,
    in_flight: usize,
    peak: usize,
    count: usize,
    retries: usize,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct QueueKey {
    at: u64,
    phase: u8,
    sequence: usize,
}
#[derive(Debug, Clone)]
enum Queued {
    Input(Event),
    Complete {
        endpoint: usize,
        started: u64,
    },
    Retry {
        id: String,
        remaining: u32,
        delay: u64,
    },
}

impl Scenario {
    pub fn validate(&self) -> Result<(), SimError> {
        if self.endpoints.is_empty() || self.endpoints.len() > MAX_ENDPOINTS {
            return Err(SimError("endpoint count must be between 1 and 256".into()));
        }
        let mut ids = BTreeMap::new();
        for (index, endpoint) in self.endpoints.iter().enumerate() {
            if endpoint.id.is_empty() || endpoint.weight == 0 {
                return Err(SimError(
                    "endpoint ids must be nonempty and weights positive".into(),
                ));
            }
            if ids.insert(endpoint.id.as_str(), index).is_some() {
                return Err(SimError("endpoint ids must be unique".into()));
            }
        }
        if self.events.len() > MAX_EVENTS {
            return Err(SimError("event limit exceeded".into()));
        }
        let mut event_ids = BTreeMap::new();
        for event in &self.events {
            match event {
                Event::Request { id, .. }
                    if id.is_empty() || event_ids.insert(id, ()).is_some() =>
                {
                    return Err(SimError("request ids must be nonempty and unique".into()))
                }
                Event::Health { endpoint, .. }
                | Event::Latency { endpoint, .. }
                | Event::Readiness { endpoint, .. }
                    if !ids.contains_key(endpoint.as_str()) =>
                {
                    return Err(SimError(format!("unknown endpoint {endpoint}")))
                }
                _ => {}
            }
        }
        Ok(())
    }
}

pub fn simulate(scenario: &Scenario) -> Result<Report, SimError> {
    scenario.validate()?;
    let mut endpoints: Vec<Runtime> = scenario
        .endpoints
        .iter()
        .cloned()
        .map(|spec| Runtime {
            spec,
            in_flight: 0,
            peak: 0,
            count: 0,
            retries: 0,
        })
        .collect();
    let index: BTreeMap<String, usize> = endpoints
        .iter()
        .enumerate()
        .map(|(i, e)| (e.spec.id.clone(), i))
        .collect();
    let mut queue = BTreeMap::new();
    for (sequence, event) in scenario.events.iter().cloned().enumerate() {
        let at = event_time(&event);
        queue.insert(
            QueueKey {
                at,
                phase: 1,
                sequence,
            },
            Queued::Input(event),
        );
    }
    let mut sequence = scenario.events.len();
    let mut cursor = 0usize;
    let mut attempts = BTreeMap::new();
    let (mut requests, mut completed, mut unavailable, mut retry_count) = (0, 0, 0, 0);
    let mut latencies = Vec::new();
    while let Some((key, event)) = queue.pop_first() {
        match event {
            Queued::Input(Event::Health {
                endpoint, healthy, ..
            }) => endpoints[index[&endpoint]].spec.healthy = healthy,
            Queued::Input(Event::Readiness {
                endpoint, ready, ..
            }) => endpoints[index[&endpoint]].spec.ready = ready,
            Queued::Input(Event::Latency {
                endpoint,
                latency_ms,
                ..
            }) => endpoints[index[&endpoint]].spec.latency_ms = latency_ms,
            Queued::Input(Event::Request {
                id,
                max_retries,
                retry_delay_ms,
                ..
            }) => {
                requests += 1;
                AttemptContext {
                    cursor: &mut cursor,
                    endpoints: &mut endpoints,
                    strategy: scenario.strategy,
                    queue: &mut queue,
                    sequence: &mut sequence,
                    attempts: &mut attempts,
                    unavailable: &mut unavailable,
                    retry_count: &mut retry_count,
                }
                .attempt(id, max_retries, retry_delay_ms, false, key.at)?;
            }
            Queued::Retry {
                id,
                remaining,
                delay,
            } => AttemptContext {
                cursor: &mut cursor,
                endpoints: &mut endpoints,
                strategy: scenario.strategy,
                queue: &mut queue,
                sequence: &mut sequence,
                attempts: &mut attempts,
                unavailable: &mut unavailable,
                retry_count: &mut retry_count,
            }
            .attempt(id, remaining, delay, true, key.at)?,
            Queued::Complete { endpoint, started } => {
                endpoints[endpoint].in_flight -= 1;
                completed += 1;
                latencies.push(key.at.saturating_sub(started));
            }
        }
    }
    latencies.sort_unstable();
    let mut endpoint_report = BTreeMap::new();
    for e in endpoints {
        endpoint_report.insert(
            e.spec.id,
            EndpointReport {
                requests: e.count,
                retries: e.retries,
                in_flight_peak: e.peak,
            },
        );
    }
    Ok(Report {
        seed: scenario.seed,
        strategy: scenario.strategy,
        requests,
        completed,
        unavailable,
        retries: retry_count,
        retry_attempts: attempts,
        latency_p50_ms: percentile(&latencies, 50),
        latency_p95_ms: percentile(&latencies, 95),
        latency_p99_ms: percentile(&latencies, 99),
        endpoints: endpoint_report,
    })
}

struct AttemptContext<'a> {
    cursor: &'a mut usize,
    endpoints: &'a mut [Runtime],
    strategy: Strategy,
    queue: &'a mut BTreeMap<QueueKey, Queued>,
    sequence: &'a mut usize,
    attempts: &'a mut BTreeMap<String, usize>,
    unavailable: &'a mut usize,
    retry_count: &'a mut usize,
}

impl AttemptContext<'_> {
    fn attempt(
        &mut self,
        id: String,
        remaining: u32,
        delay: u64,
        is_retry: bool,
        now: u64,
    ) -> Result<(), SimError> {
        let endpoints = &mut self.endpoints;
        let candidates: Vec<usize> = endpoints
            .iter()
            .enumerate()
            .filter(|(_, e)| e.spec.healthy && e.spec.ready)
            .map(|(i, _)| i)
            .collect();
        if candidates.is_empty() {
            if remaining > 0 {
                let at = now
                    .checked_add(delay)
                    .ok_or_else(|| SimError("event time overflow".into()))?;
                *self.sequence += 1;
                self.queue.insert(
                    QueueKey {
                        at,
                        phase: 1,
                        sequence: *self.sequence,
                    },
                    Queued::Retry {
                        id: id.clone(),
                        remaining: remaining - 1,
                        delay,
                    },
                );
                *self.retry_count += 1;
                *self.attempts.entry(id).or_insert(0) += 1;
            } else {
                *self.unavailable += 1;
            }
            return Ok(());
        }
        let selected = match self.strategy {
            Strategy::RoundRobin => {
                let choice = candidates[*self.cursor % candidates.len()];
                *self.cursor = self.cursor.wrapping_add(1);
                choice
            }
            Strategy::LeastRequest => *candidates
                .iter()
                .min_by_key(|&&i| (endpoints[i].in_flight, i))
                .unwrap(),
            Strategy::WeightedLatency => *candidates
                .iter()
                .min_by(|&&a, &&b| {
                    let left = (endpoints[a].spec.latency_ms as u128)
                        * (endpoints[a].in_flight as u128 + 1)
                        * endpoints[b].spec.weight as u128;
                    let right = (endpoints[b].spec.latency_ms as u128)
                        * (endpoints[b].in_flight as u128 + 1)
                        * endpoints[a].spec.weight as u128;
                    left.cmp(&right).then(a.cmp(&b))
                })
                .unwrap(),
        };
        let runtime = &mut endpoints[selected];
        runtime.in_flight += 1;
        runtime.peak = runtime.peak.max(runtime.in_flight);
        runtime.count += 1;
        if is_retry {
            runtime.retries += 1;
        }
        let finish = now
            .checked_add(runtime.spec.latency_ms.max(1))
            .ok_or_else(|| SimError("completion time overflow".into()))?;
        *self.sequence += 1;
        self.queue.insert(
            QueueKey {
                at: finish,
                phase: 0,
                sequence: *self.sequence,
            },
            Queued::Complete {
                endpoint: selected,
                started: now,
            },
        );
        Ok(())
    }
}
fn event_time(event: &Event) -> u64 {
    match event {
        Event::Request { at_ms, .. }
        | Event::Health { at_ms, .. }
        | Event::Latency { at_ms, .. }
        | Event::Readiness { at_ms, .. } => *at_ms,
    }
}
fn percentile(values: &[u64], p: usize) -> u64 {
    values
        .get(values.len().saturating_sub(1).saturating_mul(p) / 100)
        .copied()
        .unwrap_or(0)
}

#[derive(Debug)]
pub struct SimError(pub String);
impl fmt::Display for SimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for SimError {}

#[cfg(test)]
mod tests {
    use super::*;
    fn scenario(strategy: Strategy) -> Scenario {
        Scenario {
            seed: 17,
            strategy,
            endpoints: vec![
                Endpoint {
                    id: "a".into(),
                    weight: 1,
                    healthy: true,
                    ready: true,
                    latency_ms: 4,
                },
                Endpoint {
                    id: "b".into(),
                    weight: 1,
                    healthy: true,
                    ready: true,
                    latency_ms: 8,
                },
            ],
            events: (0..8)
                .map(|i| Event::Request {
                    at_ms: 0,
                    id: format!("r{i}"),
                    max_retries: 0,
                    retry_delay_ms: 1,
                })
                .collect(),
        }
    }
    #[test]
    fn seeded_metrics_are_repeatable_and_routing_is_strategy_specific() {
        let rr = simulate(&scenario(Strategy::RoundRobin)).unwrap();
        assert_eq!(rr, simulate(&scenario(Strategy::RoundRobin)).unwrap());
        assert_eq!(
            (rr.endpoints["a"].requests, rr.endpoints["b"].requests),
            (4, 4)
        );
        let latency = simulate(&scenario(Strategy::WeightedLatency)).unwrap();
        assert!(latency.endpoints["a"].requests > latency.endpoints["b"].requests);
    }
    #[test]
    fn unavailable_requests_retry_with_a_bounded_attribution() {
        let mut s = scenario(Strategy::RoundRobin);
        s.endpoints.iter_mut().for_each(|e| e.healthy = false);
        s.events = vec![Event::Request {
            at_ms: 0,
            id: "down".into(),
            max_retries: 2,
            retry_delay_ms: 3,
        }];
        let report = simulate(&s).unwrap();
        assert_eq!((report.retries, report.unavailable), (2, 1));
        assert_eq!(report.retry_attempts["down"], 2);
    }
}
