use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const SCHEMA_VERSION: u32 = 1;
pub const MAX_EVENTS: usize = 1_000_000;
pub const MAX_SYNTHETIC_REQUESTS: usize = MAX_EVENTS / 2;
pub const MAX_ROUTES: usize = 1_024;
pub const MAX_LABEL_BYTES: usize = 128;
pub const MAX_TOKENS_PER_DIRECTION: u32 = 1_000_000;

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
#[serde(deny_unknown_fields)]
pub struct RequestEvent {
    pub schema_version: u32,
    pub id: String,
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub required: BTreeSet<Capability>,
    pub max_cost_micros: Option<u64>,
    pub max_latency_ms: Option<u64>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OutcomeEvent {
    pub schema_version: u32,
    pub request_id: String,
    pub provider: String,
    pub model: String,
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub latency_ms: u64,
    pub cost_micros: u64,
    pub capabilities: BTreeSet<Capability>,
    pub success: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Route {
    pub provider: String,
    pub model: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub schema_version: u32,
    pub name: String,
    pub fallback: Vec<Route>,
    pub budget_micros: Option<u64>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Assignment {
    pub request_id: String,
    pub selected: Option<Route>,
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

fn valid_label(value: &str) -> bool {
    !value.trim().is_empty()
        && value.len() <= MAX_LABEL_BYTES
        && !value.chars().any(char::is_control)
}

impl Policy {
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != SCHEMA_VERSION {
            return Err("unsupported policy schema_version".into());
        }
        if !valid_label(&self.name) || self.fallback.is_empty() {
            return Err("policy name and fallback routes must be nonempty".into());
        }
        if self.fallback.len() > MAX_ROUTES {
            return Err("policy exceeds route limit".into());
        }
        let mut seen = BTreeSet::new();
        for route in &self.fallback {
            if !valid_label(&route.provider)
                || !valid_label(&route.model)
                || !seen.insert((&route.provider, &route.model))
            {
                return Err(
                    "fallback routes must have unique, bounded provider/model names".into(),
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
            || !valid_label(&r.id)
            || r.input_tokens > MAX_TOKENS_PER_DIRECTION
            || r.output_tokens > MAX_TOKENS_PER_DIRECTION
            || !ids.insert(&r.id)
        {
            return Err(format!("invalid or duplicate request event {:?}", r.id));
        }
        request_tokens.insert(r.id.as_str(), (r.input_tokens, r.output_tokens));
    }
    let mut outcome_keys = BTreeSet::new();
    for o in outcomes {
        if o.schema_version != SCHEMA_VERSION
            || !valid_label(&o.request_id)
            || !valid_label(&o.provider)
            || !valid_label(&o.model)
            || o.input_tokens > MAX_TOKENS_PER_DIRECTION
            || o.output_tokens > MAX_TOKENS_PER_DIRECTION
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
                selected: Some(Route {
                    provider: outcome.provider.clone(),
                    model: outcome.model.clone(),
                }),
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
    let n = count.min(MAX_SYNTHETIC_REQUESTS);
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

    fn event_request(id: &str, required: &[Capability]) -> RequestEvent {
        RequestEvent {
            schema_version: SCHEMA_VERSION,
            id: id.into(),
            input_tokens: 10,
            output_tokens: 5,
            required: required.iter().cloned().collect(),
            max_cost_micros: None,
            max_latency_ms: None,
        }
    }

    fn event_outcome(
        request_id: &str,
        provider: &str,
        model: &str,
        cost_micros: u64,
        latency_ms: u64,
        capabilities: &[Capability],
        success: bool,
    ) -> OutcomeEvent {
        OutcomeEvent {
            schema_version: SCHEMA_VERSION,
            request_id: request_id.into(),
            provider: provider.into(),
            model: model.into(),
            input_tokens: 10,
            output_tokens: 5,
            latency_ms,
            cost_micros,
            capabilities: capabilities.iter().cloned().collect(),
            success,
        }
    }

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
    fn fallback_respects_request_constraints_and_exact_aggregate_budget() {
        let policy = Policy {
            schema_version: SCHEMA_VERSION,
            name: "bounded-fallback".into(),
            fallback: vec![
                Route {
                    provider: "fast".into(),
                    model: "text".into(),
                },
                Route {
                    provider: "capable".into(),
                    model: "tools".into(),
                },
            ],
            budget_micros: Some(10),
        };
        let requests = vec![
            event_request("one", &[Capability::Tools]),
            event_request("two", &[Capability::Tools]),
        ];
        let outcomes = vec![
            event_outcome("one", "fast", "text", 1, 5, &[Capability::Text], true),
            event_outcome("one", "capable", "tools", 10, 8, &[Capability::Tools], true),
            event_outcome("two", "fast", "text", 1, 5, &[Capability::Text], true),
            event_outcome("two", "capable", "tools", 10, 8, &[Capability::Tools], true),
        ];

        let metrics = replay(&policy, &requests, &outcomes).unwrap();
        assert_eq!(metrics.estimated_cost_micros, 10);
        assert_eq!(metrics.routed, 1);
        assert_eq!(metrics.unrouteable, 1);
        assert_eq!(metrics.policy_violations, 1);
        assert_eq!(
            metrics.assignments[0].selected,
            Some(policy.fallback[1].clone())
        );
        assert_eq!(
            metrics.assignments[1].reason.as_deref(),
            Some("policy_budget")
        );
    }

    #[test]
    fn per_request_ceilings_skip_candidates_and_keep_route_identity_structured() {
        let policy = Policy {
            schema_version: SCHEMA_VERSION,
            name: "request-ceilings".into(),
            fallback: vec![
                Route {
                    provider: "fast".into(),
                    model: "too-costly".into(),
                },
                Route {
                    provider: "slow".into(),
                    model: "too-slow".into(),
                },
                Route {
                    provider: "provider/with/slash".into(),
                    model: "model/also/slashed".into(),
                },
            ],
            budget_micros: None,
        };
        let mut request = event_request("limited", &[Capability::Text]);
        request.max_cost_micros = Some(5);
        request.max_latency_ms = Some(10);
        let outcomes = vec![
            event_outcome(
                "limited",
                "fast",
                "too-costly",
                6,
                5,
                &[Capability::Text],
                true,
            ),
            event_outcome(
                "limited",
                "slow",
                "too-slow",
                4,
                11,
                &[Capability::Text],
                true,
            ),
            event_outcome(
                "limited",
                "provider/with/slash",
                "model/also/slashed",
                5,
                10,
                &[Capability::Text],
                true,
            ),
        ];

        let metrics = replay(&policy, &[request], &outcomes).unwrap();
        assert_eq!(metrics.routed, 1);
        assert_eq!(metrics.estimated_cost_micros, 5);
        assert_eq!(
            metrics.assignments[0].selected,
            Some(policy.fallback[2].clone())
        );
    }

    #[test]
    fn event_validation_and_empty_latency_metrics_are_explicit() {
        let policy = Policy {
            schema_version: SCHEMA_VERSION,
            name: "failure-only".into(),
            fallback: vec![Route {
                provider: "provider/with/slash".into(),
                model: "model".into(),
            }],
            budget_micros: None,
        };
        let mut request = event_request("zero-output-is-valid", &[Capability::Text]);
        request.output_tokens = 0;
        let requests = vec![request];
        let mut failed = event_outcome(
            "zero-output-is-valid",
            "provider/with/slash",
            "model",
            0,
            0,
            &[Capability::Text],
            false,
        );
        failed.output_tokens = 0;

        let metrics = replay(&policy, &requests, &[failed.clone()]).unwrap();
        assert_eq!(metrics.routed, 0);
        assert_eq!(metrics.p50_latency_ms, None);
        assert_eq!(
            metrics.assignments[0].reason.as_deref(),
            Some("no_eligible_outcome")
        );

        let mut orphan = failed;
        orphan.request_id = "unknown".into();
        assert!(replay(&policy, &requests, &[orphan]).is_err());
        let malformed: Result<RequestEvent, _> = serde_json::from_str(
            r#"{"schema_version":1,"id":"x","input_tokens":1,"output_tokens":0,"required":[],"max_cost_micros":null,"max_latency_ms":null,"extra":true}"#,
        );
        assert!(malformed.is_err());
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
