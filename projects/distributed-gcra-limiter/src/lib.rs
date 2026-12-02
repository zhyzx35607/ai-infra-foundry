//! Deterministic GCRA admission and hierarchical policy evaluation.
//!
//! All times are signed Unix nanoseconds supplied by the caller. The core
//! never reads a clock, so replay and simulation decisions are reproducible.

pub mod simulator;

use std::collections::BTreeMap;

const NANOS_PER_SECOND: i64 = 1_000_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Policy {
    pub rate_per_second: i64,
    pub burst: i64,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct State {
    /// Theoretical arrival time in Unix nanoseconds. `None` is an empty state.
    pub tat_ns: Option<i64>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Decision {
    pub allowed: bool,
    pub retry_after_ns: i64,
    pub state: State,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidPolicy,
    InvalidCost,
    ArithmeticOverflow,
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = match self {
            Self::InvalidPolicy => "invalid GCRA policy",
            Self::InvalidCost => "cost must be positive and no greater than burst",
            Self::ArithmeticOverflow => "GCRA timestamp arithmetic overflow",
        };
        formatter.write_str(message)
    }
}

impl std::error::Error for Error {}

/// Apply one weighted GCRA transition without mutating the supplied state.
pub fn evaluate(policy: Policy, state: &State, now_ns: i64, cost: i64) -> Result<Decision, Error> {
    if policy.rate_per_second <= 0 || policy.rate_per_second > NANOS_PER_SECOND || policy.burst <= 0
    {
        return Err(Error::InvalidPolicy);
    }
    if cost <= 0 || cost > policy.burst {
        return Err(Error::InvalidCost);
    }

    let interval = NANOS_PER_SECOND / policy.rate_per_second
        + i64::from(NANOS_PER_SECOND % policy.rate_per_second != 0);
    let tolerance = interval
        .checked_mul(policy.burst - 1)
        .ok_or(Error::ArithmeticOverflow)?;
    let increment = interval
        .checked_mul(cost)
        .ok_or(Error::ArithmeticOverflow)?;
    let old_tat = state.tat_ns.unwrap_or(now_ns);
    let allow_at = old_tat
        .checked_sub(tolerance)
        .ok_or(Error::ArithmeticOverflow)?;
    if now_ns < allow_at {
        return Ok(Decision {
            allowed: false,
            retry_after_ns: allow_at
                .checked_sub(now_ns)
                .ok_or(Error::ArithmeticOverflow)?,
            state: *state,
        });
    }
    let base = old_tat.max(now_ns);
    let tat_ns = base
        .checked_add(increment)
        .ok_or(Error::ArithmeticOverflow)?;
    Ok(Decision {
        allowed: true,
        retry_after_ns: 0,
        state: State {
            tat_ns: Some(tat_ns),
        },
    })
}

/// A policy attached to a hierarchical key. More specific keys take
/// precedence, with lexical key order providing deterministic tie breaking.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limit<'a> {
    pub key: &'a str,
    pub policy: Policy,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HierarchicalDecision {
    pub allowed: bool,
    pub limiting_key: Option<String>,
    pub retry_after_ns: i64,
    pub reason: &'static str,
}

/// Checks all applicable limits atomically. Every limit must admit the request
/// before any of their states are committed. A rejection reports the first
/// failing limit under specificity-then-lexical precedence.
pub fn evaluate_hierarchy(
    limits: &[Limit<'_>],
    states: &mut BTreeMap<String, State>,
    now_ns: i64,
    cost: i64,
) -> Result<HierarchicalDecision, Error> {
    let mut ordered: Vec<_> = limits.iter().collect();
    ordered.sort_by(|a, b| b.key.len().cmp(&a.key.len()).then_with(|| a.key.cmp(b.key)));
    let mut transitions = Vec::with_capacity(ordered.len());
    for limit in ordered {
        let state = states.get(limit.key).copied().unwrap_or_default();
        let decision = evaluate(limit.policy, &state, now_ns, cost)?;
        if !decision.allowed {
            return Ok(HierarchicalDecision {
                allowed: false,
                limiting_key: Some(limit.key.to_owned()),
                retry_after_ns: decision.retry_after_ns,
                reason: "rate_limit_exceeded",
            });
        }
        transitions.push((limit.key, decision.state));
    }
    for (key, state) in transitions {
        states.insert(key.to_owned(), state);
    }
    Ok(HierarchicalDecision {
        allowed: true,
        limiting_key: None,
        retry_after_ns: 0,
        reason: "admitted",
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weighted_boundary_and_atomic_hierarchy() {
        let policy = Policy {
            rate_per_second: 2,
            burst: 3,
        };
        let first = evaluate(policy, &State::default(), 0, 2).unwrap();
        assert!(first.allowed);
        assert_eq!(first.state.tat_ns, Some(1_000_000_000));
        let boundary = evaluate(policy, &first.state, 0, 1).unwrap();
        assert!(boundary.allowed);
        let denied = evaluate(policy, &boundary.state, 0, 1).unwrap();
        assert!(!denied.allowed);
        assert_eq!(denied.retry_after_ns, 500_000_000);

        let mut states = BTreeMap::new();
        states.insert(
            "tenant/a".to_owned(),
            State {
                tat_ns: Some(2_000_000_000),
            },
        );
        let limits = [
            Limit {
                key: "tenant",
                policy: Policy {
                    rate_per_second: 1,
                    burst: 10,
                },
            },
            Limit {
                key: "tenant/a",
                policy: Policy {
                    rate_per_second: 1,
                    burst: 1,
                },
            },
        ];
        let result = evaluate_hierarchy(&limits, &mut states, 0, 1).unwrap();
        assert_eq!(result.limiting_key.as_deref(), Some("tenant/a"));
        assert_eq!(result.reason, "rate_limit_exceeded");
        assert_eq!(states.get("tenant"), None);
    }
}
