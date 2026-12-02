use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ResponseDirectives {
    pub max_age: Option<u64>,
    pub s_maxage: Option<u64>,
    pub no_cache: bool,
    pub no_store: bool,
    pub must_revalidate: bool,
    pub stale_while_revalidate: Option<u64>,
    pub stale_if_error: Option<u64>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RequestDirectives {
    pub no_cache: bool,
    pub max_age: Option<u64>,
    pub min_fresh: Option<u64>,
    pub max_stale: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedResponse {
    pub stored_at: u64,
    pub date: u64,
    pub age: u64,
    pub directives: ResponseDirectives,
    pub expires_at: Option<u64>,
    pub etag: Option<String>,
    pub last_modified: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    FreshHit,
    StaleHit,
    Revalidate,
    OriginFetch,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Decision {
    pub action: Action,
    pub freshness_lifetime: u64,
    pub current_age: u64,
    pub rule: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OriginOutcome {
    #[default]
    Success,
    Error,
}

pub fn evaluate(
    response: &CachedResponse,
    request: &RequestDirectives,
    now: u64,
    shared: bool,
) -> Decision {
    let d = &response.directives;
    let (lifetime, lifetime_rule) = if shared && d.s_maxage.is_some() {
        (d.s_maxage.unwrap_or(0), "s_maxage")
    } else if let Some(value) = d.max_age {
        (value, "max_age")
    } else if let Some(expiry) = response.expires_at {
        (expiry.saturating_sub(response.date), "expires")
    } else {
        (0, "heuristic_default_zero")
    };
    let resident_time = now.saturating_sub(response.stored_at);
    let current_age = response.age.saturating_add(resident_time);
    let remaining = lifetime.saturating_sub(current_age);
    let req_lifetime = request.max_age.unwrap_or(u64::MAX);
    let request_freshness_ok =
        current_age.saturating_add(request.min_fresh.unwrap_or(0)) <= req_lifetime;
    let is_fresh = current_age < lifetime
        && remaining >= request.min_fresh.unwrap_or(0)
        && request_freshness_ok;
    let forced = request.no_cache || d.no_cache;
    let staleness = current_age.saturating_sub(lifetime);
    let action = if d.no_store {
        Action::OriginFetch
    } else if is_fresh && !forced {
        Action::FreshHit
    } else if !forced
        && !d.must_revalidate
        && (d
            .stale_while_revalidate
            .is_some_and(|window| staleness <= window)
            || request.max_stale.is_some_and(|max| staleness <= max))
    {
        Action::StaleHit
    } else if response.etag.is_some() || response.last_modified.is_some() {
        Action::Revalidate
    } else {
        Action::OriginFetch
    };
    let rule = match action {
        Action::FreshHit if forced => "request_or_response_no_cache",
        Action::FreshHit => lifetime_rule,
        Action::StaleHit
            if d.stale_while_revalidate
                .is_some_and(|window| staleness <= window)
                && !request.max_stale.is_some_and(|max| staleness <= max) =>
        {
            "stale_while_revalidate"
        }
        Action::StaleHit => "request_max_stale",
        Action::Revalidate if forced => "forced_revalidation",
        Action::Revalidate => "stale_validator_available",
        Action::OriginFetch if d.no_store => "response_no_store",
        Action::OriginFetch => "stale_without_validator",
    }
    .to_owned();
    Decision {
        action,
        freshness_lifetime: lifetime,
        current_age,
        rule,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scenario {
    pub response: CachedResponse,
    #[serde(default)]
    pub shared_cache: bool,
    pub requests: Vec<TimedRequest>,
    #[serde(default)]
    pub seed: Option<u64>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimedRequest {
    pub at: u64,
    #[serde(default)]
    pub directives: RequestDirectives,
    #[serde(default)]
    pub validator_matches: bool,
    #[serde(default)]
    pub origin_outcome: OriginOutcome,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Counts {
    pub hits: u64,
    pub revalidations: u64,
    pub origin_fetches: u64,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScenarioResult {
    pub decisions: Vec<Decision>,
    pub counts: Counts,
}

/// Build a reproducible request timeline from a seed. This small xorshift stream is
/// deliberately specified here so identical inputs always produce identical output.
pub fn seeded_timeline(seed: u64, start: u64, count: usize, interval: u64) -> Vec<TimedRequest> {
    let mut state = seed;
    (0..count)
        .map(|index| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            TimedRequest {
                at: start.saturating_add((index as u64).saturating_mul(interval)),
                directives: RequestDirectives::default(),
                validator_matches: state & 1 == 0,
                origin_outcome: if state & 2 == 0 {
                    OriginOutcome::Success
                } else {
                    OriginOutcome::Error
                },
            }
        })
        .collect()
}

pub fn run_scenario(scenario: &Scenario) -> ScenarioResult {
    let mut decisions = Vec::new();
    let mut counts = Counts::default();
    let mut current = scenario.response.clone();
    for request in &scenario.requests {
        let decision = evaluate(
            &current,
            &request.directives,
            request.at,
            scenario.shared_cache,
        );
        let stale_if_error = request.origin_outcome == OriginOutcome::Error
            && current.directives.stale_if_error.is_some_and(|window| {
                decision
                    .current_age
                    .saturating_sub(decision.freshness_lifetime)
                    <= window
            });
        let decision = if stale_if_error && decision.action == Action::Revalidate {
            Decision {
                action: Action::StaleHit,
                rule: "stale_if_error".into(),
                ..decision
            }
        } else {
            decision
        };
        match decision.action {
            Action::FreshHit => counts.hits += 1,
            Action::StaleHit if decision.rule == "stale_while_revalidate" => {
                counts.hits += 1;
                counts.revalidations += 1;
                if request.origin_outcome == OriginOutcome::Success {
                    current.stored_at = request.at;
                    current.date = request.at;
                    current.age = 0;
                }
            }
            Action::StaleHit if decision.rule == "stale_if_error" => {
                counts.hits += 1;
                counts.revalidations += 1;
            }
            Action::StaleHit => counts.hits += 1,
            Action::Revalidate => {
                counts.revalidations += 1;
                if request.origin_outcome == OriginOutcome::Error {
                    counts.origin_fetches += 1;
                } else if request.validator_matches {
                    current.stored_at = request.at;
                    current.date = request.at;
                    current.age = 0;
                } else {
                    counts.origin_fetches += 1;
                    current.stored_at = request.at;
                    current.date = request.at;
                    current.age = 0;
                }
            }
            Action::OriginFetch => {
                counts.origin_fetches += 1;
                if request.origin_outcome == OriginOutcome::Success {
                    current.stored_at = request.at;
                    current.date = request.at;
                    current.age = 0;
                }
            }
        }
        decisions.push(decision);
    }
    ScenarioResult { decisions, counts }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn response() -> CachedResponse {
        CachedResponse {
            stored_at: 100,
            date: 100,
            age: 0,
            directives: ResponseDirectives {
                max_age: Some(10),
                stale_while_revalidate: Some(5),
                ..Default::default()
            },
            expires_at: None,
            etag: Some("v1".into()),
            last_modified: None,
        }
    }
    #[test]
    fn freshness_validators_and_forced_revalidation_are_inspectable() {
        let r = response();
        assert_eq!(
            evaluate(&r, &Default::default(), 105, false).action,
            Action::FreshHit
        );
        assert_eq!(
            evaluate(&r, &Default::default(), 110, false).rule,
            "stale_while_revalidate"
        );
        assert_eq!(
            evaluate(
                &r,
                &RequestDirectives {
                    no_cache: true,
                    ..Default::default()
                },
                105,
                false
            )
            .rule,
            "forced_revalidation"
        );
        assert_eq!(
            evaluate(&r, &Default::default(), 105, true).freshness_lifetime,
            10
        );
    }

    #[test]
    fn stale_extensions_and_seeded_timeline_are_deterministic() {
        let mut r = response();
        r.directives.stale_while_revalidate = Some(0);
        r.directives.stale_if_error = Some(5);
        let scenario = Scenario {
            response: r,
            shared_cache: false,
            seed: Some(7),
            requests: vec![TimedRequest {
                at: 112,
                directives: RequestDirectives::default(),
                validator_matches: false,
                origin_outcome: OriginOutcome::Error,
            }],
        };
        let result = run_scenario(&scenario);
        assert_eq!(result.counts.hits, 1);
        assert_eq!(result.counts.revalidations, 1);
        assert_eq!(result.counts.origin_fetches, 0);
        assert_eq!(result.decisions[0].rule, "stale_if_error");
        assert_eq!(seeded_timeline(42, 10, 4, 3), seeded_timeline(42, 10, 4, 3));
    }
}
