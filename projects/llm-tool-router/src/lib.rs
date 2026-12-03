use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Capability {
    Text,
    Image,
    Audio,
    Tools,
    Json,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Health {
    Healthy,
    Degraded,
    Unhealthy,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Estimate {
    pub version: u64,
    pub cost_per_input_token_micros: u64,
    pub cost_per_output_token_micros: u64,
    pub latency_ms: u64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct Endpoint {
    pub id: String,
    pub capabilities: BTreeSet<Capability>,
    pub health: Health,
    pub available: bool,
    pub estimate: Estimate,
    pub max_context_tokens: u32,
    pub max_output_tokens: u32,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct RegistrySnapshot {
    pub schema_version: u32,
    pub revision: String,
    pub endpoints: Vec<Endpoint>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct RouteRequest {
    pub schema_version: u32,
    pub request_id: String,
    pub input_tokens: u32,
    pub output_tokens: u32,
    #[serde(default)]
    pub required_capabilities: BTreeSet<Capability>,
    #[serde(default)]
    pub excluded_endpoints: BTreeSet<String>,
    pub max_cost_micros: Option<u64>,
    pub max_latency_ms: Option<u64>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct ScoreComponents {
    pub estimated_cost_micros: u64,
    pub latency_ms: u64,
    /// 1 for degraded endpoints, 0 for healthy endpoints.
    pub health_penalty: u8,
    pub cost_weight: u32,
    pub latency_weight: u32,
    pub health_weight: u32,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct Candidate {
    pub endpoint_id: String,
    pub estimate_version: u64,
    pub score: ScoreComponents,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case", tag = "status")]
pub enum RouteOutcome {
    Routed {
        endpoint_id: String,
        candidate: Candidate,
        ranked_candidates: Vec<Candidate>,
        snapshot_revision: String,
    },
    NoRoute {
        request_id: String,
        snapshot_revision: String,
        rejected: BTreeMap<String, Vec<RejectionReason>>,
        global_reasons: Vec<RejectionReason>,
    },
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case", tag = "reason", content = "detail")]
pub enum RejectionReason {
    EmptyRegistry,
    Excluded,
    Unavailable,
    Unhealthy,
    MissingCapability(Capability),
    ContextLimit,
    OutputLimit,
    CostOverflow,
    CostBudget { estimated: u64, limit: u64 },
    LatencyBudget { estimated: u64, limit: u64 },
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct RouterConfig {
    pub schema_version: u32,
    pub cost_weight: u32,
    pub latency_weight: u32,
    pub health_weight: u32,
}

impl Default for RouterConfig {
    fn default() -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            cost_weight: 1,
            latency_weight: 1,
            health_weight: 1,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ValidationError {
    UnsupportedSchema { kind: &'static str, version: u32 },
    EmptyRevision,
    EmptyId,
    DuplicateEndpoint(String),
    InvalidEndpoint(String),
    InvalidRequest,
    InvalidWeights,
}

impl std::fmt::Display for ValidationError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}
impl std::error::Error for ValidationError {}

impl RegistrySnapshot {
    pub fn validate(&self) -> Result<(), ValidationError> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(ValidationError::UnsupportedSchema {
                kind: "snapshot",
                version: self.schema_version,
            });
        }
        if self.revision.trim().is_empty() {
            return Err(ValidationError::EmptyRevision);
        }
        let mut ids = BTreeSet::new();
        for e in &self.endpoints {
            if e.id.trim().is_empty() {
                return Err(ValidationError::EmptyId);
            }
            if !ids.insert(&e.id) {
                return Err(ValidationError::DuplicateEndpoint(e.id.clone()));
            }
            if e.max_context_tokens == 0
                || e.max_output_tokens == 0
                || e.estimate.version == 0
                || e.estimate.latency_ms == 0
            {
                return Err(ValidationError::InvalidEndpoint(e.id.clone()));
            }
        }
        Ok(())
    }
}

pub fn route(
    snapshot: &RegistrySnapshot,
    request: &RouteRequest,
    config: &RouterConfig,
) -> Result<RouteOutcome, ValidationError> {
    snapshot.validate()?;
    if request.schema_version != SCHEMA_VERSION {
        return Err(ValidationError::UnsupportedSchema {
            kind: "request",
            version: request.schema_version,
        });
    }
    if config.schema_version != SCHEMA_VERSION {
        return Err(ValidationError::UnsupportedSchema {
            kind: "config",
            version: config.schema_version,
        });
    }
    if request.request_id.trim().is_empty()
        || request.input_tokens == 0
        || request.output_tokens == 0
    {
        return Err(ValidationError::InvalidRequest);
    }
    if config.cost_weight == 0 && config.latency_weight == 0 && config.health_weight == 0 {
        return Err(ValidationError::InvalidWeights);
    }
    let mut accepted = Vec::new();
    let mut rejected = BTreeMap::new();
    for endpoint in &snapshot.endpoints {
        let mut reasons = Vec::new();
        if request.excluded_endpoints.contains(&endpoint.id) {
            reasons.push(RejectionReason::Excluded);
        }
        if !endpoint.available {
            reasons.push(RejectionReason::Unavailable);
        }
        match endpoint.health {
            Health::Unhealthy => reasons.push(RejectionReason::Unhealthy),
            Health::Degraded => (),
            Health::Healthy => (),
        }
        for capability in request
            .required_capabilities
            .difference(&endpoint.capabilities)
        {
            reasons.push(RejectionReason::MissingCapability(capability.clone()));
        }
        let context_tokens = u64::from(request.input_tokens) + u64::from(request.output_tokens);
        if context_tokens > u64::from(endpoint.max_context_tokens) {
            reasons.push(RejectionReason::ContextLimit);
        }
        if request.output_tokens > endpoint.max_output_tokens {
            reasons.push(RejectionReason::OutputLimit);
        }
        let cost = u64::from(request.input_tokens)
            .checked_mul(endpoint.estimate.cost_per_input_token_micros)
            .and_then(|x| {
                u64::from(request.output_tokens)
                    .checked_mul(endpoint.estimate.cost_per_output_token_micros)
                    .and_then(|y| x.checked_add(y))
            });
        if cost.is_none() {
            reasons.push(RejectionReason::CostOverflow);
        }
        let cost = cost.unwrap_or(u64::MAX);
        if let Some(limit) = request.max_cost_micros {
            if cost > limit {
                reasons.push(RejectionReason::CostBudget {
                    estimated: cost,
                    limit,
                });
            }
        }
        if let Some(limit) = request.max_latency_ms {
            if endpoint.estimate.latency_ms > limit {
                reasons.push(RejectionReason::LatencyBudget {
                    estimated: endpoint.estimate.latency_ms,
                    limit,
                });
            }
        }
        if reasons.is_empty() {
            accepted.push((
                endpoint,
                Candidate {
                    endpoint_id: endpoint.id.clone(),
                    estimate_version: endpoint.estimate.version,
                    score: ScoreComponents {
                        estimated_cost_micros: cost,
                        latency_ms: endpoint.estimate.latency_ms,
                        health_penalty: if endpoint.health == Health::Degraded {
                            1
                        } else {
                            0
                        },
                        cost_weight: config.cost_weight,
                        latency_weight: config.latency_weight,
                        health_weight: config.health_weight,
                    },
                },
            ));
        } else {
            rejected.insert(endpoint.id.clone(), reasons);
        }
    }
    if accepted.is_empty() {
        let global_reasons = if snapshot.endpoints.is_empty() {
            vec![RejectionReason::EmptyRegistry]
        } else {
            Vec::new()
        };
        return Ok(RouteOutcome::NoRoute {
            request_id: request.request_id.clone(),
            snapshot_revision: snapshot.revision.clone(),
            rejected,
            global_reasons,
        });
    }
    accepted.sort_by(|(ea, a), (eb, b)| {
        let ascore = weighted_score(&a.score);
        let bscore = weighted_score(&b.score);
        ascore
            .cmp(&bscore)
            .then_with(|| {
                a.score
                    .estimated_cost_micros
                    .cmp(&b.score.estimated_cost_micros)
            })
            .then_with(|| a.score.latency_ms.cmp(&b.score.latency_ms))
            .then_with(|| a.score.health_penalty.cmp(&b.score.health_penalty))
            .then_with(|| ea.id.cmp(&eb.id))
    });
    let ranked_candidates: Vec<_> = accepted
        .into_iter()
        .map(|(_, candidate)| candidate)
        .collect();
    let candidate = ranked_candidates[0].clone();
    Ok(RouteOutcome::Routed {
        endpoint_id: candidate.endpoint_id.clone(),
        candidate,
        ranked_candidates,
        snapshot_revision: snapshot.revision.clone(),
    })
}

fn weighted_score(s: &ScoreComponents) -> u128 {
    u128::from(s.estimated_cost_micros) * u128::from(s.cost_weight)
        + u128::from(s.latency_ms) * u128::from(s.latency_weight)
        + u128::from(s.health_penalty) * 1_000_000 * u128::from(s.health_weight)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn endpoint(
        id: &str,
        caps: &[Capability],
        health: Health,
        available: bool,
        cost: u64,
        latency: u64,
    ) -> Endpoint {
        Endpoint {
            id: id.into(),
            capabilities: caps.iter().cloned().collect(),
            health,
            available,
            estimate: Estimate {
                version: 1,
                cost_per_input_token_micros: cost,
                cost_per_output_token_micros: cost,
                latency_ms: latency,
            },
            max_context_tokens: 8192,
            max_output_tokens: 2048,
        }
    }
    fn request() -> RouteRequest {
        RouteRequest {
            schema_version: 1,
            request_id: "r1".into(),
            input_tokens: 10,
            output_tokens: 10,
            required_capabilities: [Capability::Text].into_iter().collect(),
            excluded_endpoints: BTreeSet::new(),
            max_cost_micros: None,
            max_latency_ms: None,
        }
    }
    fn snapshot(endpoints: Vec<Endpoint>) -> RegistrySnapshot {
        RegistrySnapshot {
            schema_version: 1,
            revision: "snapshot-7".into(),
            endpoints,
        }
    }
    #[test]
    fn routes_and_explains_capability_health_and_budget_rejections() {
        let s = snapshot(vec![
            endpoint("cap-miss", &[], Health::Healthy, true, 1, 10),
            endpoint("sick", &[Capability::Text], Health::Unhealthy, true, 1, 10),
            endpoint("costly", &[Capability::Text], Health::Healthy, true, 20, 10),
            endpoint("ok", &[Capability::Text], Health::Healthy, true, 1, 10),
        ]);
        let mut r = request();
        r.max_cost_micros = Some(50);
        match route(&s, &r, &RouterConfig::default()).unwrap() {
            RouteOutcome::Routed { endpoint_id, .. } => assert_eq!(endpoint_id, "ok"),
            other => panic!("unexpected outcome: {other:?}"),
        }
        r.max_cost_micros = Some(1);
        match route(&s, &r, &RouterConfig::default()).unwrap() {
            RouteOutcome::NoRoute { rejected, .. } => {
                assert!(rejected["cap-miss"]
                    .contains(&RejectionReason::MissingCapability(Capability::Text)));
                assert!(rejected["sick"].contains(&RejectionReason::Unhealthy));
                assert!(rejected["costly"]
                    .iter()
                    .any(|x| matches!(x, RejectionReason::CostBudget { .. })));
                assert!(rejected["ok"]
                    .iter()
                    .any(|x| matches!(x, RejectionReason::CostBudget { .. })));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }
    #[test]
    fn tied_candidates_have_stable_lexical_choice_independent_of_snapshot_order() {
        let a = endpoint("alpha", &[Capability::Text], Health::Healthy, true, 1, 5);
        let b = endpoint("beta", &[Capability::Text], Health::Healthy, true, 1, 5);
        let expected = route(
            &snapshot(vec![b.clone(), a.clone()]),
            &request(),
            &RouterConfig::default(),
        )
        .unwrap();
        let actual = route(&snapshot(vec![a, b]), &request(), &RouterConfig::default()).unwrap();
        assert_eq!(expected, actual);
        assert!(
            matches!(actual, RouteOutcome::Routed { endpoint_id, .. } if endpoint_id == "alpha")
        );
    }

    #[test]
    fn equal_weighted_scores_use_cost_latency_health_then_id_tiebreaks() {
        let cheaper_slower = endpoint("beta", &[Capability::Text], Health::Healthy, true, 1, 21);
        let costlier_faster = endpoint("alpha", &[Capability::Text], Health::Healthy, true, 2, 1);
        let mut r = request();
        r.max_latency_ms = Some(21);
        let result = route(
            &snapshot(vec![costlier_faster, cheaper_slower]),
            &r,
            &RouterConfig::default(),
        )
        .unwrap();
        assert!(
            matches!(result, RouteOutcome::Routed { endpoint_id, .. } if endpoint_id == "beta")
        );
    }

    #[test]
    fn degraded_endpoints_remain_eligible_and_return_the_applied_weights() {
        let s = snapshot(vec![
            endpoint(
                "degraded",
                &[Capability::Text],
                Health::Degraded,
                true,
                1,
                5,
            ),
            endpoint("healthy", &[Capability::Text], Health::Healthy, true, 1, 5),
        ]);
        let config = RouterConfig {
            schema_version: SCHEMA_VERSION,
            cost_weight: 2,
            latency_weight: 3,
            health_weight: 4,
        };
        let result = route(&s, &request(), &config).unwrap();
        match result {
            RouteOutcome::Routed {
                ranked_candidates, ..
            } => {
                assert_eq!(ranked_candidates[0].endpoint_id, "healthy");
                assert_eq!(ranked_candidates[1].endpoint_id, "degraded");
                let degraded = &ranked_candidates[1].score;
                assert_eq!(degraded.health_penalty, 1);
                assert_eq!(degraded.cost_weight, 2);
                assert_eq!(degraded.latency_weight, 3);
                assert_eq!(degraded.health_weight, 4);
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    #[test]
    fn no_route_explains_unhealthy_unavailable_and_latency_rejections() {
        let s = snapshot(vec![
            endpoint("sick", &[Capability::Text], Health::Unhealthy, true, 1, 5),
            endpoint("offline", &[Capability::Text], Health::Healthy, false, 1, 5),
            endpoint("slow", &[Capability::Text], Health::Healthy, true, 1, 20),
        ]);
        let mut r = request();
        r.max_latency_ms = Some(10);
        match route(&s, &r, &RouterConfig::default()).unwrap() {
            RouteOutcome::NoRoute { rejected, .. } => {
                assert!(rejected["sick"].contains(&RejectionReason::Unhealthy));
                assert!(rejected["offline"].contains(&RejectionReason::Unavailable));
                assert!(rejected["slow"].contains(&RejectionReason::LatencyBudget {
                    estimated: 20,
                    limit: 10,
                }));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    #[test]
    fn large_nonzero_weights_are_valid() {
        let s = snapshot(vec![endpoint(
            "edge",
            &[Capability::Text],
            Health::Healthy,
            true,
            1,
            1,
        )]);
        let config = RouterConfig {
            schema_version: SCHEMA_VERSION,
            cost_weight: u32::MAX,
            latency_weight: u32::MAX,
            health_weight: u32::MAX,
        };
        assert!(matches!(
            route(&s, &request(), &config),
            Ok(RouteOutcome::Routed { .. })
        ));
    }

    #[test]
    fn context_sums_are_checked_without_u32_overflow() {
        let mut endpoint = endpoint("edge", &[Capability::Text], Health::Healthy, true, 0, 1);
        endpoint.max_context_tokens = u32::MAX;
        endpoint.max_output_tokens = u32::MAX;
        let mut r = request();
        r.input_tokens = u32::MAX;
        r.output_tokens = 1;
        match route(&snapshot(vec![endpoint]), &r, &RouterConfig::default()).unwrap() {
            RouteOutcome::NoRoute { rejected, .. } => {
                assert!(rejected["edge"].contains(&RejectionReason::ContextLimit));
            }
            other => panic!("unexpected outcome: {other:?}"),
        }
    }

    #[test]
    fn exclusions_and_empty_registry_return_structured_reasons() {
        let s = snapshot(vec![endpoint(
            "alpha",
            &[Capability::Text],
            Health::Healthy,
            true,
            1,
            5,
        )]);
        let mut r = request();
        r.excluded_endpoints.insert("alpha".into());
        assert!(
            matches!(route(&s, &r, &RouterConfig::default()).unwrap(), RouteOutcome::NoRoute { rejected, .. } if rejected["alpha"].contains(&RejectionReason::Excluded))
        );
        assert!(
            matches!(route(&snapshot(vec![]), &request(), &RouterConfig::default()).unwrap(), RouteOutcome::NoRoute { global_reasons, .. } if global_reasons == vec![RejectionReason::EmptyRegistry])
        );
    }

    #[test]
    fn blank_endpoint_ids_have_a_specific_validation_error() {
        let invalid = snapshot(vec![endpoint(
            " ",
            &[Capability::Text],
            Health::Healthy,
            true,
            1,
            5,
        )]);
        assert_eq!(invalid.validate(), Err(ValidationError::EmptyId));
    }
}
