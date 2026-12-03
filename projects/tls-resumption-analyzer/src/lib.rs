use serde::de::{Error as DeError, SeqAccess, Visitor};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::str::FromStr;

pub const MAX_EVENTS: usize = 1_000_000;
pub const MAX_INPUT_BYTES: usize = 128 * 1024 * 1024;
pub const MAX_POLICIES: usize = 10_000;
pub const MAX_KEY_LEN: usize = 36;
pub const MAX_SETUP_LATENCY_MS: u32 = 120_000;
pub const MAX_CACHE_CAPACITY: usize = 1_000_000;
pub const MAX_TTL_MS: u64 = 31_536_000_000;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Workload {
    pub schema_version: u8,
    #[serde(deserialize_with = "deserialize_events")]
    pub events: Vec<ConnectionEvent>,
}

fn deserialize_events<'de, D>(deserializer: D) -> Result<Vec<ConnectionEvent>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct EventsVisitor;

    impl<'de> Visitor<'de> for EventsVisitor {
        type Value = Vec<ConnectionEvent>;

        fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(formatter, "an array with at most {MAX_EVENTS} events")
        }

        fn visit_seq<A>(self, mut sequence: A) -> Result<Self::Value, A::Error>
        where
            A: SeqAccess<'de>,
        {
            let mut events = Vec::new();
            while let Some(event) = sequence.next_element()? {
                if events.len() == MAX_EVENTS {
                    return Err(A::Error::custom(format!(
                        "events exceeds the limit of {MAX_EVENTS} entries"
                    )));
                }
                events.push(event);
            }
            Ok(events)
        }
    }

    deserializer.deserialize_seq(EventsVisitor)
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct ConnectionEvent {
    pub timestamp_ms: u64,
    pub protocol: Protocol,
    pub resumption_outcome: ResumptionOutcome,
    pub setup_latency_ms: u32,
    pub cache_key: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum Protocol {
    #[serde(rename = "tls_1_2")]
    Tls12,
    #[serde(rename = "tls_1_3")]
    Tls13,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ResumptionOutcome {
    Full,
    Resumed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Policy {
    pub capacity: usize,
    pub ttl_ms: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LatencyOverrides {
    pub full_setup_ms: Option<u32>,
    pub resumed_setup_ms: Option<u32>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct LatencyDistribution {
    pub count: usize,
    pub min_ms: Option<u32>,
    pub p50_ms: Option<u32>,
    pub p95_ms: Option<u32>,
    pub max_ms: Option<u32>,
    pub mean_ms: Option<f64>,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ObservedMetrics {
    pub full_handshakes: usize,
    pub resumed_handshakes: usize,
    pub hit_ratio: f64,
    pub setup_latency_ms: ObservedLatency,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ObservedLatency {
    pub full: LatencyDistribution,
    pub resumed: LatencyDistribution,
    pub all: LatencyDistribution,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct PolicyMetrics {
    pub capacity: usize,
    pub ttl_ms: u64,
    pub connections: usize,
    pub full_handshakes: usize,
    pub resumed_handshakes: usize,
    pub hit_ratio: f64,
    pub cold_misses: usize,
    pub expiry_misses: usize,
    pub eviction_misses: usize,
    pub peak_cache_entries: usize,
    pub estimated_setup_cost_ms: f64,
    pub estimated_savings_vs_all_full_ms: f64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct PolicyComparison {
    pub policy: PolicyMetrics,
    pub hit_ratio_delta_vs_baseline: f64,
    pub setup_cost_delta_vs_baseline_ms: f64,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct ComparisonReport {
    pub schema_version: u8,
    pub observed: ObservedMetrics,
    pub baseline_capacity: usize,
    pub baseline_ttl_ms: u64,
    pub comparisons: Vec<PolicyComparison>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AbsenceCause {
    Expired,
    Evicted,
}

#[derive(Clone, Debug)]
struct Entry {
    expires_at_ms: u64,
    last_used: u64,
}

#[derive(Default)]
struct Cache {
    entries: HashMap<String, Entry>,
    expiry_order: BTreeSet<(u64, String)>,
    lru_order: BTreeSet<(u64, String)>,
    absence_cause: HashMap<String, AbsenceCause>,
    peak_entries: usize,
}

#[derive(Debug)]
pub struct AnalyzerError(pub String);

impl fmt::Display for AnalyzerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for AnalyzerError {}

impl Workload {
    pub fn from_json(input: &str) -> Result<Self, AnalyzerError> {
        if input.len() > MAX_INPUT_BYTES {
            return Err(AnalyzerError(format!(
                "input exceeds {MAX_INPUT_BYTES} bytes"
            )));
        }
        let workload: Self = serde_json::from_str(input)
            .map_err(|error| AnalyzerError(format!("invalid workload JSON: {error}")))?;
        workload.validate()?;
        Ok(workload)
    }

    pub fn validate(&self) -> Result<(), AnalyzerError> {
        if self.schema_version != 1 {
            return Err(AnalyzerError("schema_version must be 1".into()));
        }
        if self.events.is_empty() || self.events.len() > MAX_EVENTS {
            return Err(AnalyzerError(format!(
                "events must contain 1..={MAX_EVENTS} entries"
            )));
        }
        let mut previous = None;
        for (index, event) in self.events.iter().enumerate() {
            if event.setup_latency_ms > MAX_SETUP_LATENCY_MS {
                return Err(AnalyzerError(format!(
                    "events[{index}].setup_latency_ms exceeds {MAX_SETUP_LATENCY_MS}"
                )));
            }
            if !is_anonymized_key(&event.cache_key) {
                return Err(AnalyzerError(format!(
                    "events[{index}].cache_key must be key_ followed by 32 lowercase hex characters"
                )));
            }
            if previous.is_some_and(|timestamp| event.timestamp_ms < timestamp) {
                return Err(AnalyzerError(format!(
                    "events[{index}].timestamp_ms is earlier than the preceding event"
                )));
            }
            previous = Some(event.timestamp_ms);
        }
        Ok(())
    }

    pub fn observed_metrics(&self) -> ObservedMetrics {
        let mut full = Vec::new();
        let mut resumed = Vec::new();
        let mut all = Vec::with_capacity(self.events.len());
        for event in &self.events {
            all.push(event.setup_latency_ms);
            match event.resumption_outcome {
                ResumptionOutcome::Full => full.push(event.setup_latency_ms),
                ResumptionOutcome::Resumed => resumed.push(event.setup_latency_ms),
            }
        }
        let count = self.events.len();
        ObservedMetrics {
            full_handshakes: full.len(),
            resumed_handshakes: resumed.len(),
            hit_ratio: ratio(resumed.len(), count),
            setup_latency_ms: ObservedLatency {
                full: distribution(full),
                resumed: distribution(resumed),
                all: distribution(all),
            },
        }
    }

    pub fn compare_policies(
        &self,
        policies: &[Policy],
        overrides: LatencyOverrides,
    ) -> Result<ComparisonReport, AnalyzerError> {
        self.validate()?;
        if policies.is_empty() {
            return Err(AnalyzerError("at least one policy is required".into()));
        }
        if policies.len() > MAX_POLICIES {
            return Err(AnalyzerError(format!(
                "policy sweep exceeds {MAX_POLICIES} combinations"
            )));
        }
        for (name, value) in [
            ("full", overrides.full_setup_ms),
            ("resumed", overrides.resumed_setup_ms),
        ] {
            if value.is_some_and(|latency| latency > MAX_SETUP_LATENCY_MS) {
                return Err(AnalyzerError(format!(
                    "{name} setup latency override exceeds {MAX_SETUP_LATENCY_MS} ms"
                )));
            }
        }
        for policy in policies {
            validate_policy(policy)?;
        }

        let observed = self.observed_metrics();
        let full_latency = resolve_latency(
            "full",
            overrides.full_setup_ms,
            &observed.setup_latency_ms.full,
        )?;
        let simulated = policies
            .iter()
            .map(|policy| {
                simulate(
                    self,
                    policy,
                    full_latency,
                    overrides.resumed_setup_ms,
                    &observed,
                )
            })
            .collect::<Result<Vec<_>, _>>()?;
        let baseline_hit_ratio = simulated[0].hit_ratio;
        let baseline_setup_cost_ms = simulated[0].estimated_setup_cost_ms;
        let comparisons = simulated
            .into_iter()
            .map(|metrics| PolicyComparison {
                hit_ratio_delta_vs_baseline: metrics.hit_ratio - baseline_hit_ratio,
                setup_cost_delta_vs_baseline_ms: metrics.estimated_setup_cost_ms
                    - baseline_setup_cost_ms,
                policy: metrics,
            })
            .collect();
        Ok(ComparisonReport {
            schema_version: 1,
            observed,
            baseline_capacity: policies[0].capacity,
            baseline_ttl_ms: policies[0].ttl_ms,
            comparisons,
        })
    }
}

fn is_anonymized_key(key: &str) -> bool {
    const PREFIX: &str = "key_";
    key.len() == MAX_KEY_LEN
        && key.starts_with(PREFIX)
        && key[PREFIX.len()..]
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn validate_policy(policy: &Policy) -> Result<(), AnalyzerError> {
    if policy.capacity == 0 || policy.capacity > MAX_CACHE_CAPACITY {
        return Err(AnalyzerError(format!(
            "capacity must be in 1..={MAX_CACHE_CAPACITY}"
        )));
    }
    if policy.ttl_ms == 0 || policy.ttl_ms > MAX_TTL_MS {
        return Err(AnalyzerError(format!("ttl_ms must be in 1..={MAX_TTL_MS}")));
    }
    Ok(())
}

fn resolve_latency(
    kind: &str,
    override_ms: Option<u32>,
    measured: &LatencyDistribution,
) -> Result<f64, AnalyzerError> {
    override_ms
        .map(f64::from)
        .or(measured.mean_ms)
        .ok_or_else(|| {
            AnalyzerError(format!(
                "cannot estimate {kind} setup cost: no observed {kind} latency; provide a latency override"
            ))
        })
}

fn simulate(
    workload: &Workload,
    policy: &Policy,
    full_latency_ms: f64,
    resumed_override_ms: Option<u32>,
    observed: &ObservedMetrics,
) -> Result<PolicyMetrics, AnalyzerError> {
    let mut cache = Cache::default();
    let mut full_handshakes = 0;
    let mut resumed_handshakes = 0;
    let mut cold_misses = 0;
    let mut expiry_misses = 0;
    let mut eviction_misses = 0;

    for (sequence, event) in workload.events.iter().enumerate() {
        let sequence = u64::try_from(sequence)
            .map_err(|_| AnalyzerError("event sequence exceeds u64".into()))?;
        cache.expire_through(event.timestamp_ms);
        if let Some(entry) = cache.entries.get(&event.cache_key) {
            cache
                .expiry_order
                .remove(&(entry.expires_at_ms, event.cache_key.clone()));
            cache
                .lru_order
                .remove(&(entry.last_used, event.cache_key.clone()));
            let expires_at_ms = event
                .timestamp_ms
                .checked_add(policy.ttl_ms)
                .ok_or_else(|| AnalyzerError("timestamp plus ttl_ms overflows u64".into()))?;
            cache.insert(event.cache_key.clone(), expires_at_ms, sequence);
            resumed_handshakes += 1;
        } else {
            match cache.absence_cause.remove(&event.cache_key) {
                Some(AbsenceCause::Expired) => expiry_misses += 1,
                Some(AbsenceCause::Evicted) => eviction_misses += 1,
                None => cold_misses += 1,
            }
            full_handshakes += 1;
            let expires_at_ms = event
                .timestamp_ms
                .checked_add(policy.ttl_ms)
                .ok_or_else(|| AnalyzerError("timestamp plus ttl_ms overflows u64".into()))?;
            if cache.entries.len() == policy.capacity {
                cache.evict_lru();
            }
            cache.insert(event.cache_key.clone(), expires_at_ms, sequence);
        }
    }

    let connections = workload.events.len();
    let resumed_latency = if resumed_handshakes > 0 {
        Some(resolve_latency(
            "resumed",
            resumed_override_ms,
            &observed.setup_latency_ms.resumed,
        )?)
    } else {
        resumed_override_ms.map(f64::from)
    };
    let estimated_setup_cost_ms = full_handshakes as f64 * full_latency_ms
        + resumed_handshakes as f64 * resumed_latency.unwrap_or(0.0);
    let all_full_cost_ms = connections as f64 * full_latency_ms;
    Ok(PolicyMetrics {
        capacity: policy.capacity,
        ttl_ms: policy.ttl_ms,
        connections,
        full_handshakes,
        resumed_handshakes,
        hit_ratio: ratio(resumed_handshakes, connections),
        cold_misses,
        expiry_misses,
        eviction_misses,
        peak_cache_entries: cache.peak_entries,
        estimated_setup_cost_ms,
        estimated_savings_vs_all_full_ms: all_full_cost_ms - estimated_setup_cost_ms,
    })
}

impl Cache {
    fn expire_through(&mut self, timestamp_ms: u64) {
        while let Some((expires_at_ms, key)) = self.expiry_order.first().cloned() {
            if expires_at_ms > timestamp_ms {
                break;
            }
            self.expiry_order.remove(&(expires_at_ms, key.clone()));
            if let Some(entry) = self.entries.remove(&key) {
                self.lru_order.remove(&(entry.last_used, key.clone()));
                self.absence_cause.insert(key, AbsenceCause::Expired);
            }
        }
    }

    fn insert(&mut self, key: String, expires_at_ms: u64, sequence: u64) {
        self.absence_cause.remove(&key);
        self.expiry_order.insert((expires_at_ms, key.clone()));
        self.lru_order.insert((sequence, key.clone()));
        self.entries.insert(
            key,
            Entry {
                expires_at_ms,
                last_used: sequence,
            },
        );
        self.peak_entries = self.peak_entries.max(self.entries.len());
    }

    fn evict_lru(&mut self) {
        if let Some((last_used, key)) = self.lru_order.first().cloned() {
            self.lru_order.remove(&(last_used, key.clone()));
            if let Some(entry) = self.entries.remove(&key) {
                self.expiry_order
                    .remove(&(entry.expires_at_ms, key.clone()));
                self.absence_cause.insert(key, AbsenceCause::Evicted);
            }
        }
    }
}

fn ratio(numerator: usize, denominator: usize) -> f64 {
    numerator as f64 / denominator as f64
}

fn distribution(mut values: Vec<u32>) -> LatencyDistribution {
    if values.is_empty() {
        return LatencyDistribution {
            count: 0,
            min_ms: None,
            p50_ms: None,
            p95_ms: None,
            max_ms: None,
            mean_ms: None,
        };
    }
    values.sort_unstable();
    let count = values.len();
    let nearest_rank = |percent: usize| values[count.saturating_mul(percent).div_ceil(100) - 1];
    let sum: u64 = values.iter().map(|&value| u64::from(value)).sum();
    LatencyDistribution {
        count,
        min_ms: values.first().copied(),
        p50_ms: Some(nearest_rank(50)),
        p95_ms: Some(nearest_rank(95)),
        max_ms: values.last().copied(),
        mean_ms: Some(sum as f64 / count as f64),
    }
}

impl FromStr for Policy {
    type Err = AnalyzerError;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let (capacity, ttl_ms) = value
            .split_once(':')
            .ok_or_else(|| AnalyzerError("policy must be CAPACITY:TTL_MS".into()))?;
        let policy = Policy {
            capacity: capacity
                .parse()
                .map_err(|_| AnalyzerError("invalid policy capacity".into()))?,
            ttl_ms: ttl_ms
                .parse()
                .map_err(|_| AnalyzerError("invalid policy ttl_ms".into()))?,
        };
        validate_policy(&policy)?;
        Ok(policy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(index: u8) -> String {
        format!("key_{index:032x}")
    }

    fn workload() -> Workload {
        let rows = [
            (0, 0, 100, ResumptionOutcome::Full),
            (1, 1, 120, ResumptionOutcome::Full),
            (2, 0, 20, ResumptionOutcome::Resumed),
            (3, 2, 110, ResumptionOutcome::Full),
            (4, 1, 130, ResumptionOutcome::Full),
            (8, 1, 25, ResumptionOutcome::Resumed),
            (14, 1, 140, ResumptionOutcome::Full),
            (16, 2, 115, ResumptionOutcome::Full),
        ];
        Workload {
            schema_version: 1,
            events: rows
                .into_iter()
                .map(
                    |(timestamp_ms, cache_key, setup_latency_ms, resumption_outcome)| {
                        ConnectionEvent {
                            timestamp_ms,
                            protocol: Protocol::Tls13,
                            resumption_outcome,
                            setup_latency_ms,
                            cache_key: key(cache_key),
                        }
                    },
                )
                .collect(),
        }
    }

    #[test]
    fn hand_calculated_cache_outcomes_and_latency_cost_match() {
        let report = workload()
            .compare_policies(
                &[
                    Policy {
                        capacity: 1,
                        ttl_ms: 5,
                    },
                    Policy {
                        capacity: 2,
                        ttl_ms: 5,
                    },
                    Policy {
                        capacity: 3,
                        ttl_ms: 5,
                    },
                ],
                LatencyOverrides::default(),
            )
            .unwrap();
        let rows = &report.comparisons;
        assert_eq!(
            (
                rows[0].policy.resumed_handshakes,
                rows[0].policy.expiry_misses,
                rows[0].policy.eviction_misses,
                rows[0].policy.cold_misses,
                rows[0].policy.peak_cache_entries,
            ),
            (1, 1, 3, 3, 1)
        );
        assert_eq!(
            (
                rows[1].policy.resumed_handshakes,
                rows[1].policy.expiry_misses,
                rows[1].policy.eviction_misses,
                rows[1].policy.cold_misses,
                rows[1].policy.peak_cache_entries,
            ),
            (2, 2, 1, 3, 2)
        );
        assert_eq!(
            (
                rows[2].policy.resumed_handshakes,
                rows[2].policy.expiry_misses,
                rows[2].policy.eviction_misses,
                rows[2].policy.cold_misses,
                rows[2].policy.peak_cache_entries,
            ),
            (3, 2, 0, 3, 3)
        );
        assert!((rows[1].policy.hit_ratio - 0.25).abs() < f64::EPSILON);
        assert_eq!(report.observed.full_handshakes, 6);
        assert_eq!(report.observed.resumed_handshakes, 2);
        assert_eq!(report.observed.setup_latency_ms.full.p50_ms, Some(115));
        assert_eq!(report.observed.setup_latency_ms.resumed.p95_ms, Some(25));
        assert!((rows[1].policy.estimated_setup_cost_ms - 760.0).abs() < f64::EPSILON);
    }

    #[test]
    fn schema_rejects_secret_fields_raw_keys_and_invalid_values() {
        let valid = r#"{"schema_version":1,"events":[{"timestamp_ms":0,"protocol":"tls_1_3","resumption_outcome":"full","setup_latency_ms":1,"cache_key":"key_00000000000000000000000000000001"}]}"#;
        assert!(Workload::from_json(valid).is_ok());
        assert!(Workload::from_json(
            &valid.replace("\"events\":", "\"secret\":\"do-not-store\",\"events\":")
        )
        .is_err());
        assert!(Workload::from_json(&valid.replace(
            "key_00000000000000000000000000000001",
            "session-ticket-secret"
        ))
        .is_err());
        assert!(Workload::from_json(&valid.replace("\"tls_1_3\"", "\"tls_1_4\"")).is_err());
        assert!(
            Workload::from_json(&valid.replace("\"timestamp_ms\":0", "\"timestamp_ms\":-1"))
                .is_err()
        );
    }

    #[test]
    fn expiry_at_request_timestamp_is_a_miss_and_replacement_is_cached() {
        let workload = Workload {
            schema_version: 1,
            events: vec![
                ConnectionEvent {
                    timestamp_ms: 0,
                    protocol: Protocol::Tls12,
                    resumption_outcome: ResumptionOutcome::Full,
                    setup_latency_ms: 100,
                    cache_key: key(1),
                },
                ConnectionEvent {
                    timestamp_ms: 5,
                    protocol: Protocol::Tls12,
                    resumption_outcome: ResumptionOutcome::Full,
                    setup_latency_ms: 100,
                    cache_key: key(1),
                },
                ConnectionEvent {
                    timestamp_ms: 6,
                    protocol: Protocol::Tls12,
                    resumption_outcome: ResumptionOutcome::Resumed,
                    setup_latency_ms: 20,
                    cache_key: key(1),
                },
            ],
        };
        let report = workload
            .compare_policies(
                &[Policy {
                    capacity: 1,
                    ttl_ms: 5,
                }],
                LatencyOverrides::default(),
            )
            .unwrap();
        let metrics = &report.comparisons[0].policy;
        assert_eq!(metrics.expiry_misses, 1);
        assert_eq!(metrics.resumed_handshakes, 1);
    }
}
