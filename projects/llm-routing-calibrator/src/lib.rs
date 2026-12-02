use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const SCHEMA_VERSION: u32 = 1;
pub const MAX_EVENTS: usize = 1_000_000;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Text,
    Image,
    Audio,
    Tools,
    Json,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RequestEvent {
    pub schema_version: u32,
    pub id: String,
    pub input_tokens: u32,
    pub output_tokens: u32,
    #[serde(default)]
    pub required: BTreeSet<Capability>,
    #[serde(default)]
    pub max_cost_micros: Option<u64>,
    #[serde(default)]
    pub max_latency_ms: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct OutcomeEvent {
    pub schema_version: u32,
    pub request_id: String,
    pub provider: String,
    pub model: String,
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub latency_ms: u64,
    pub cost_micros: u64,
    #[serde(default)]
    pub capabilities: BTreeSet<Capability>,
    #[serde(default)]
    pub success: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Route {
    pub provider: String,
    pub model: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Policy {
    pub schema_version: u32,
    pub name: String,
    pub fallback: Vec<Route>,
    #[serde(default)]
    pub budget_micros: Option<u64>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Assignment {
    pub request_id: String,
    pub selected: Option<String>,
    pub cost_micros: u64,
    pub latency_ms: Option<u64>,
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Metrics {
    pub policy: String,
    pub requests: usize,
    pub routed: usize,
    pub unrouteable: usize,
    pub policy_violations: usize,
    pub estimated_cost_micros: u64,
    pub mean_latency_ms: Option<u64>,
    pub p50_latency_ms: Option<u64>,
    pub p95_latency_ms: Option<u64>,
    pub p99_latency_ms: Option<u64>,
    pub assignments: Vec<Assignment>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Sweep {
    pub seed: u64,
    pub results: Vec<Metrics>,
}

fn route_key(provider: &str, model: &str) -> String {
    format!("{provider}/{model}")
}

impl Policy {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != SCHEMA_VERSION {
            return Err("unsupported policy schema_version".into());
        }
        if self.name.trim().is_empty() || self.fallback.is_empty() {
            return Err("policy name and fallback routes must be nonempty".into());
        }
        let mut seen = BTreeSet::new();
        for route in &self.fallback {
            if route.provider.trim().is_empty()
                || route.model.trim().is_empty()
                || !seen.insert(route_key(&route.provider, &route.model))
            {
                return Err(
                    "fallback routes must have unique nonempty provider/model names".into(),
                );
            }
        }
        Ok(())
    }
}

fn validate_events(requests: &[RequestEvent], outcomes: &[OutcomeEvent]) -> Result<(), String> {
    if requests.len() > MAX_EVENTS || outcomes.len() > MAX_EVENTS {
        return Err("event count exceeds limit".into());
    }
    let mut ids = BTreeSet::new();
    let mut request_tokens = BTreeMap::new();
    for r in requests {
        if r.schema_version != SCHEMA_VERSION
            || r.id.trim().is_empty()
            || r.input_tokens == 0
            || r.output_tokens == 0
            || r.input_tokens.checked_add(r.output_tokens).is_none()
            || !ids.insert(&r.id)
        {
            return Err(format!("invalid or duplicate request event {:?}", r.id));
        }
        request_tokens.insert(r.id.as_str(), (r.input_tokens, r.output_tokens));
    }
    let mut outcome_keys = BTreeSet::new();
    for o in outcomes {
        if o.schema_version != SCHEMA_VERSION
            || o.request_id.trim().is_empty()
            || o.provider.trim().is_empty()
            || o.model.trim().is_empty()
            || o.input_tokens == 0
            || o.output_tokens == 0
            || o.latency_ms == 0
            || !outcome_keys.insert((&o.request_id, &o.provider, &o.model))
        {
            return Err(format!(
                "invalid or duplicate outcome for request {:?}",
                o.request_id
            ));
        }
        let Some(tokens) = request_tokens.get(o.request_id.as_str()) else {
            return Err(format!(
                "outcome references unknown request {:?}",
                o.request_id
            ));
        };
        if *tokens != (o.input_tokens, o.output_tokens) {
            return Err(format!(
                "outcome token counts do not match request {:?}",
                o.request_id
            ));
        }
    }
    Ok(())
}

fn percentile(samples: &[u64], numerator: usize) -> Option<u64> {
    if samples.is_empty() {
        return None;
    }
    let index = (numerator * samples.len()).div_ceil(100).saturating_sub(1);
    samples.get(index).copied()
}

pub fn replay(
    policy: &Policy,
    requests: &[RequestEvent],
    outcomes: &[OutcomeEvent],
) -> Result<Metrics, String> {
    policy.validate()?;
    validate_events(requests, outcomes)?;
    let mut by_request: BTreeMap<&str, Vec<&OutcomeEvent>> = BTreeMap::new();
    for outcome in outcomes {
        by_request
            .entry(&outcome.request_id)
            .or_default()
            .push(outcome);
    }
    let mut spent = 0u64;
    let mut latencies = Vec::new();
    let mut assignments = Vec::with_capacity(requests.len());
    let mut violations = 0;
    for request in requests {
        let mut chosen = None;
        let mut reason = "no_eligible_outcome";
        if let Some(available) = by_request.get(request.id.as_str()) {
            for route in &policy.fallback {
                let candidate = available
                    .iter()
                    .find(|o| o.provider == route.provider && o.model == route.model);
                let Some(outcome) = candidate.filter(|o| o.success) else {
                    continue;
                };
                if !request.required.is_subset(&outcome.capabilities) {
                    reason = "missing_capability";
                    continue;
                }
                if request
                    .max_cost_micros
                    .is_some_and(|limit| outcome.cost_micros > limit)
                {
                    reason = "request_cost_ceiling";
                    continue;
                }
                if request
                    .max_latency_ms
                    .is_some_and(|limit| outcome.latency_ms > limit)
                {
                    reason = "request_latency_ceiling";
                    continue;
                }
                if policy.budget_micros.is_some_and(|limit| {
                    spent
                        .checked_add(outcome.cost_micros)
                        .is_none_or(|total| total > limit)
                }) {
                    reason = "policy_budget";
                    violations += 1;
                    continue;
                }
                chosen = Some(*outcome);
                break;
            }
        }
        if let Some(outcome) = chosen {
            spent = spent
                .checked_add(outcome.cost_micros)
                .ok_or("aggregate cost overflow")?;
            latencies.push(outcome.latency_ms);
            assignments.push(Assignment {
                request_id: request.id.clone(),
                selected: Some(route_key(&outcome.provider, &outcome.model)),
                cost_micros: outcome.cost_micros,
                latency_ms: Some(outcome.latency_ms),
                reason: None,
            });
        } else {
            assignments.push(Assignment {
                request_id: request.id.clone(),
                selected: None,
                cost_micros: 0,
                latency_ms: None,
                reason: Some(reason.into()),
            });
        }
    }
    latencies.sort_unstable();
    let routed = latencies.len();
    let mean_latency_ms = if routed == 0 {
        None
    } else {
        Some(
            (latencies
                .iter()
                .map(|latency| u128::from(*latency))
                .sum::<u128>()
                / routed as u128) as u64,
        )
    };
    Ok(Metrics {
        policy: policy.name.clone(),
        requests: requests.len(),
        routed,
        unrouteable: requests.len() - routed,
        policy_violations: violations,
        estimated_cost_micros: spent,
        mean_latency_ms,
        p50_latency_ms: percentile(&latencies, 50),
        p95_latency_ms: percentile(&latencies, 95),
        p99_latency_ms: percentile(&latencies, 99),
        assignments,
    })
}

pub fn sweep(
    seed: u64,
    requests: &[RequestEvent],
    outcomes: &[OutcomeEvent],
) -> Result<Sweep, String> {
    let policies = synthetic_policies(seed);
    let results = policies
        .iter()
        .map(|p| replay(p, requests, outcomes))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(Sweep { seed, results })
}

pub fn synthetic_policies(seed: u64) -> Vec<Policy> {
    let order = if seed.is_multiple_of(2) {
        vec![("north", "swift"), ("south", "reasoner")]
    } else {
        vec![("south", "reasoner"), ("north", "swift")]
    };
    let routes = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(provider, model)| Route {
                provider: (*provider).into(),
                model: (*model).into(),
            })
            .collect()
    };
    vec![
        Policy {
            schema_version: 1,
            name: "cost_first".into(),
            fallback: routes(&[("north", "swift"), ("south", "reasoner")]),
            budget_micros: None,
        },
        Policy {
            schema_version: 1,
            name: "latency_first".into(),
            fallback: routes(&[("south", "reasoner"), ("north", "swift")]),
            budget_micros: None,
        },
        Policy {
            schema_version: 1,
            name: "budgeted".into(),
            fallback: routes(&order),
            budget_micros: Some(15_000),
        },
    ]
}

pub fn synthetic_fixture(seed: u64, count: usize) -> (Vec<RequestEvent>, Vec<OutcomeEvent>) {
    let mut state = seed;
    let mut next = || {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        state
    };
    let n = count.min(MAX_EVENTS / 2);
    let mut requests = Vec::with_capacity(n);
    let mut outcomes = Vec::with_capacity(n * 2);
    for i in 0..n {
        let pick = next();
        let required = if pick % 5 == 0 {
            [Capability::Tools].into_iter().collect()
        } else {
            [Capability::Text].into_iter().collect()
        };
        requests.push(RequestEvent {
            schema_version: 1,
            id: format!("req-{i:06}"),
            input_tokens: 100 + (pick % 900) as u32,
            output_tokens: 32 + ((pick >> 12) % 400) as u32,
            required,
            max_cost_micros: None,
            max_latency_ms: None,
        });
        let tokens = requests[i].input_tokens + requests[i].output_tokens;
        for (provider, model, factor, latency, capabilities) in [
            (
                "north",
                "swift",
                3u64,
                45u64,
                [Capability::Text].into_iter().collect(),
            ),
            (
                "south",
                "reasoner",
                8u64,
                110u64,
                [Capability::Text, Capability::Tools].into_iter().collect(),
            ),
        ] {
            outcomes.push(OutcomeEvent {
                schema_version: 1,
                request_id: requests[i].id.clone(),
                provider: provider.into(),
                model: model.into(),
                input_tokens: requests[i].input_tokens,
                output_tokens: requests[i].output_tokens,
                latency_ms: latency + pick % 30,
                cost_micros: u64::from(tokens) * factor,
                capabilities,
                success: true,
            });
        }
    }
    (requests, outcomes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_enforces_capabilities_fallback_budget_and_percentiles() {
        let (requests, outcomes) = synthetic_fixture(7, 20);
        let result = sweep(7, &requests, &outcomes).unwrap();
        assert_eq!(result.results.len(), 3);
        let budgeted = &result.results[2];
        assert!(budgeted.estimated_cost_micros <= 15_000);
        assert!(budgeted.unrouteable > 0);
        assert_eq!(budgeted.p95_latency_ms, Some(130));
        assert!(budgeted.policy_violations > 0);
    }

    #[test]
    fn deterministic_seeded_replay_and_duplicate_validation() {
        let (requests, outcomes) = synthetic_fixture(42, 50);
        assert_eq!(
            sweep(42, &requests, &outcomes).unwrap(),
            sweep(42, &requests, &outcomes).unwrap()
        );
        let mut duplicate = requests.clone();
        duplicate.push(requests[0].clone());
        assert!(replay(&synthetic_policies(42)[0], &duplicate, &outcomes).is_err());
    }
}
