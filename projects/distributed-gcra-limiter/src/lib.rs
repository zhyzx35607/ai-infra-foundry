//! Deterministic GCRA admission and hierarchical policy evaluation.
//!
//! All times are signed Unix nanoseconds supplied by the caller. The core
//! never reads a clock, so replay and simulation decisions are reproducible.

pub mod simulator;

use std::collections::{BTreeMap, BTreeSet};

const NANOS_PER_SECOND: i64 = 1_000_000_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Policy {
    pub rate_per_second: i64,
    /// Maximum request cost admitted from an empty state at one instant.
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
    /// Minimum additional time until this same request cost can be admitted.
    pub retry_after_ns: i64,
    /// The proposed next state on admission, or the unchanged state on reject.
    pub state: State,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidPolicy,
    InvalidCost,
    InvalidHierarchyKey,
    DuplicateLimitKey,
    ArithmeticOverflow,
}

impl std::fmt::Display for Error {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let message = match self {
            Self::InvalidPolicy => {
                "rate must be in 1..=1e9 requests/second and burst must be positive"
            }
            Self::InvalidCost => "cost must be positive and no greater than burst",
            Self::InvalidHierarchyKey => {
                "hierarchical keys must be non-empty slash-separated paths"
            }
            Self::DuplicateLimitKey => "hierarchical limits must not contain duplicate keys",
            Self::ArithmeticOverflow => "GCRA timestamp arithmetic overflow",
        };
        formatter.write_str(message)
    }
}

impl std::error::Error for Error {}

/// Apply one weighted GCRA transition without mutating the supplied state.
///
/// The interval is rounded up to an integer nanosecond, making this discrete
/// clock implementation conservative for rates that do not divide 1e9.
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
    let increment = interval
        .checked_mul(cost)
        .ok_or(Error::ArithmeticOverflow)?;
    if let Some(old_tat) = state.tat_ns {
        if old_tat > now_ns {
            let remaining_burst = policy.burst - cost;
            let tolerance = interval
                .checked_mul(remaining_burst)
                .ok_or(Error::ArithmeticOverflow)?;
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
        }
    }

    let base = state.tat_ns.unwrap_or(now_ns).max(now_ns);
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

/// A policy attached to a slash-separated hierarchical key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limit<'a> {
    pub key: &'a str,
    pub policy: Policy,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HierarchicalDecision {
    pub allowed: bool,
    /// The most-specific rejecting key, if a limit rejected the request.
    pub limiting_key: Option<String>,
    pub retry_after_ns: i64,
    /// `admitted`, `rate_limit_exceeded`, or `no_applicable_limits`.
    pub reason: &'static str,
}

/// Checks all supplied limits atomically. Limits are evaluated from most to
/// least specific, with lexical order as a deterministic tie breaker. The
/// caller supplies only policies applicable to its request.
pub fn evaluate_hierarchy(
    limits: &[Limit<'_>],
    states: &mut BTreeMap<String, State>,
    now_ns: i64,
    cost: i64,
) -> Result<HierarchicalDecision, Error> {
    evaluate_limits(limits, states, now_ns, cost, "admitted")
}

/// Applies only limits whose key is the request key or a slash-delimited
/// ancestor. For example, `org/team` applies to `org/team/user-7`, while
/// `org/tea` does not.
pub fn evaluate_hierarchy_for_key(
    request_key: &str,
    limits: &[Limit<'_>],
    states: &mut BTreeMap<String, State>,
    now_ns: i64,
    cost: i64,
) -> Result<HierarchicalDecision, Error> {
    if !is_valid_hierarchy_key(request_key) {
        return Err(Error::InvalidHierarchyKey);
    }
    let applicable: Vec<_> = limits
        .iter()
        .filter(|limit| {
            is_valid_hierarchy_key(limit.key) && is_ancestor_or_self(limit.key, request_key)
        })
        .copied()
        .collect();
    if limits
        .iter()
        .any(|limit| !is_valid_hierarchy_key(limit.key))
    {
        return Err(Error::InvalidHierarchyKey);
    }
    evaluate_limits(&applicable, states, now_ns, cost, "no_applicable_limits")
}

fn evaluate_limits(
    limits: &[Limit<'_>],
    states: &mut BTreeMap<String, State>,
    now_ns: i64,
    cost: i64,
    empty_reason: &'static str,
) -> Result<HierarchicalDecision, Error> {
    let mut seen = BTreeSet::new();
    for limit in limits {
        if !is_valid_hierarchy_key(limit.key) {
            return Err(Error::InvalidHierarchyKey);
        }
        if !seen.insert(limit.key) {
            return Err(Error::DuplicateLimitKey);
        }
    }

    let mut ordered: Vec<_> = limits.iter().collect();
    ordered.sort_by(|a, b| {
        hierarchy_depth(b.key)
            .cmp(&hierarchy_depth(a.key))
            .then_with(|| a.key.cmp(b.key))
    });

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
        reason: empty_reason,
    })
}

fn is_valid_hierarchy_key(key: &str) -> bool {
    !key.is_empty() && !key.starts_with('/') && !key.ends_with('/') && !key.contains("//")
}

fn hierarchy_depth(key: &str) -> usize {
    key.split('/').count()
}

fn is_ancestor_or_self(ancestor: &str, key: &str) -> bool {
    key == ancestor
        || key
            .strip_prefix(ancestor)
            .is_some_and(|suffix| suffix.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weighted_burst_boundary_retry_and_atomic_hierarchy() {
        let policy = Policy {
            rate_per_second: 2,
            burst: 3,
        };
        let first = evaluate(policy, &State::default(), 0, 2).unwrap();
        assert!(first.allowed);
        assert_eq!(first.state.tat_ns, Some(1_000_000_000));

        // Exactly the remaining burst is admissible; one more unit must wait.
        let boundary = evaluate(policy, &first.state, 0, 1).unwrap();
        assert!(boundary.allowed);
        let denied = evaluate(policy, &boundary.state, 0, 1).unwrap();
        assert!(!denied.allowed);
        assert_eq!(denied.retry_after_ns, 500_000_000);
        assert!(
            evaluate(policy, &boundary.state, denied.retry_after_ns, 1)
                .unwrap()
                .allowed
        );

        let mut states = BTreeMap::new();
        states.insert(
            "tenant".to_owned(),
            State {
                tat_ns: Some(2_000_000_000),
            },
        );
        let limits = [
            Limit {
                key: "tenant",
                policy: Policy {
                    rate_per_second: 1,
                    burst: 1,
                },
            },
            Limit {
                key: "tenant/a",
                policy: Policy {
                    rate_per_second: 1,
                    burst: 2,
                },
            },
        ];
        let result = evaluate_hierarchy(&limits, &mut states, 0, 1).unwrap();
        assert_eq!(result.limiting_key.as_deref(), Some("tenant"));
        assert_eq!(result.reason, "rate_limit_exceeded");
        assert_eq!(states.get("tenant/a"), None);
    }

    #[test]
    fn hierarchy_matches_path_components_and_rejects_duplicate_limits() {
        let limits = [
            Limit {
                key: "org",
                policy: Policy {
                    rate_per_second: 10,
                    burst: 2,
                },
            },
            Limit {
                key: "org/team",
                policy: Policy {
                    rate_per_second: 10,
                    burst: 1,
                },
            },
            Limit {
                key: "org/tea",
                policy: Policy {
                    rate_per_second: 10,
                    burst: 1,
                },
            },
        ];
        let mut states = BTreeMap::new();
        let result =
            evaluate_hierarchy_for_key("org/team/user-7", &limits, &mut states, 0, 1).unwrap();
        assert!(result.allowed);
        assert_eq!(states.len(), 2);
        let result =
            evaluate_hierarchy_for_key("org/team/user-7", &limits, &mut states, 0, 1).unwrap();
        assert_eq!(result.limiting_key.as_deref(), Some("org/team"));
        assert_eq!(result.retry_after_ns, 100_000_000);

        let duplicated = [limits[0], limits[0]];
        assert_eq!(
            evaluate_hierarchy(&duplicated, &mut states, 0, 1),
            Err(Error::DuplicateLimitKey)
        );
    }

    #[test]
    fn invalid_cost_and_timestamp_overflow_are_explicit() {
        let policy = Policy {
            rate_per_second: NANOS_PER_SECOND,
            burst: 2,
        };
        assert_eq!(
            evaluate(policy, &State::default(), 0, 3),
            Err(Error::InvalidCost)
        );
        assert_eq!(
            evaluate(
                Policy {
                    rate_per_second: 1,
                    burst: i64::MAX,
                },
                &State::default(),
                0,
                i64::MAX,
            ),
            Err(Error::ArithmeticOverflow)
        );
        let large_burst = evaluate(
            Policy {
                rate_per_second: 1,
                burst: i64::MAX,
            },
            &State::default(),
            0,
            1,
        )
        .unwrap();
        assert!(large_burst.allowed);
        assert_eq!(large_burst.state.tat_ns, Some(NANOS_PER_SECOND));
    }
}
