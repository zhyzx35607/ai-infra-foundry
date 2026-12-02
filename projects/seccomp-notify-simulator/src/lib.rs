use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX_INPUT_BYTES: usize = 1_048_576;
pub const MAX_REQUESTS: usize = 10_000;
pub const MAX_RULES: usize = 1_000;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyscallRequest {
    pub id: u64,
    pub pid: u32,
    pub syscall: String,
    #[serde(default)]
    pub args: Vec<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Listener {
    pub open: bool,
    pub timeout_us: u64,
    pub fail_closed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Policy {
    #[serde(default)]
    pub rules: Vec<Rule>,
    pub default: Action,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Rule {
    pub syscall: String,
    #[serde(default)]
    pub predicates: Vec<Predicate>,
    pub action: Action,
    #[serde(default)]
    pub explanation: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Predicate {
    pub arg: usize,
    pub op: Compare,
    pub value: u64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Compare {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    Allow,
    Deny,
    Errno { errno: u16 },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Response {
    Continue,
    Value { value: i64 },
    Error { errno: u16 },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Failure {
    ListenerClosed,
    ListenerTimeout,
    InvalidResponse,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Allowed,
    Denied,
    Errno,
    FailedClosed,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Outcome {
    pub request_id: u64,
    pub decision: Decision,
    pub errno: Option<u16>,
    pub response: Option<Response>,
    pub matched_rule: Option<usize>,
    pub explanation: String,
    pub latency_us: u64,
    pub failure: Option<Failure>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Scenario {
    pub listener: Listener,
    pub policy: Policy,
    pub requests: Vec<SyscallRequest>,
    #[serde(default)]
    pub responses: BTreeMap<u64, Response>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Summary {
    pub total: usize,
    pub allowed: usize,
    pub denied: usize,
    pub errno: usize,
    pub failed: usize,
    pub failures: BTreeMap<String, usize>,
    pub total_latency_us: u64,
    pub outcomes: Vec<Outcome>,
}

fn valid_action(action: &Action) -> bool {
    !matches!(
        action,
        Action::Errno { errno: 0 }
            | Action::Errno {
                errno: 255..=u16::MAX
            }
    )
}

fn action_outcome(
    action: &Action,
    req_id: u64,
    index: Option<usize>,
    explanation: String,
    latency: u64,
) -> Outcome {
    let (decision, errno, response) = match action {
        Action::Allow => (Decision::Allowed, None, Some(Response::Continue)),
        Action::Deny => (
            Decision::Denied,
            Some(1),
            Some(Response::Error { errno: 1 }),
        ),
        Action::Errno { errno } => (
            Decision::Errno,
            Some(*errno),
            Some(Response::Error { errno: *errno }),
        ),
    };
    Outcome {
        request_id: req_id,
        decision,
        errno,
        response,
        matched_rule: index,
        explanation,
        latency_us: latency,
        failure: None,
    }
}

fn compare(op: Compare, left: u64, right: u64) -> bool {
    match op {
        Compare::Eq => left == right,
        Compare::Ne => left != right,
        Compare::Lt => left < right,
        Compare::Le => left <= right,
        Compare::Gt => left > right,
        Compare::Ge => left >= right,
    }
}

pub fn simulate(scenario: &Scenario) -> Result<Summary, String> {
    if scenario.requests.len() > MAX_REQUESTS {
        return Err(format!("request limit is {MAX_REQUESTS}"));
    }
    if scenario.policy.rules.len() > MAX_RULES {
        return Err(format!("rule limit is {MAX_RULES}"));
    }
    if !valid_action(&scenario.policy.default)
        || scenario
            .policy
            .rules
            .iter()
            .any(|r| !valid_action(&r.action))
    {
        return Err("errno actions require errno in 1..=254".into());
    }
    let mut ids = scenario.requests.iter().map(|r| r.id).collect::<Vec<_>>();
    ids.sort_unstable();
    if ids.windows(2).any(|w| w[0] == w[1]) {
        return Err("request ids must be unique".into());
    }
    let mut outcomes = Vec::with_capacity(scenario.requests.len());
    for req in &scenario.requests {
        let failure = if !scenario.listener.open {
            Some(Failure::ListenerClosed)
        } else if scenario.listener.timeout_us == 0 {
            Some(Failure::ListenerTimeout)
        } else {
            None
        };
        if let Some(failure) = failure {
            let outcome = if scenario.listener.fail_closed {
                Outcome {
                    request_id: req.id,
                    decision: Decision::FailedClosed,
                    errno: Some(1),
                    response: None,
                    matched_rule: None,
                    explanation: "listener unavailable; fail-closed policy applied".into(),
                    latency_us: scenario.listener.timeout_us,
                    failure: Some(failure),
                }
            } else {
                action_outcome(
                    &scenario.policy.default,
                    req.id,
                    None,
                    "listener unavailable; configured default applied".into(),
                    scenario.listener.timeout_us,
                )
            };
            outcomes.push(outcome);
            continue;
        }
        let matched = scenario.policy.rules.iter().enumerate().find(|(_, rule)| {
            rule.syscall == req.syscall
                && rule.predicates.iter().all(|p| {
                    req.args
                        .get(p.arg)
                        .is_some_and(|v| compare(p.op, *v, p.value))
                })
        });
        let (action, idx, explain) = match matched {
            Some((index, rule)) => (
                &rule.action,
                Some(index),
                rule.explanation
                    .clone()
                    .unwrap_or_else(|| format!("rule {index} matched {}", rule.syscall)),
            ),
            None => (
                &scenario.policy.default,
                None,
                "no rule matched; default action applied".into(),
            ),
        };
        let latency = scenario.listener.timeout_us.min(100);
        let mut out = action_outcome(action, req.id, idx, explain, latency);
        if let Some(response) = scenario.responses.get(&req.id) {
            let valid = match response {
                Response::Continue => matches!(action, Action::Allow),
                Response::Value { .. } => matches!(action, Action::Allow),
                Response::Error { errno } => (1..=254).contains(errno),
            };
            if !valid {
                out = Outcome {
                    request_id: req.id,
                    decision: if scenario.listener.fail_closed {
                        Decision::FailedClosed
                    } else {
                        Decision::Errno
                    },
                    errno: Some(if scenario.listener.fail_closed { 1 } else { 22 }),
                    response: None,
                    matched_rule: idx,
                    explanation: "broker response is invalid for the policy decision".into(),
                    latency_us: latency,
                    failure: Some(Failure::InvalidResponse),
                };
            } else {
                out.response = Some(response.clone());
                match response {
                    Response::Continue | Response::Value { .. } => {
                        out.decision = Decision::Allowed;
                        out.errno = None;
                    }
                    Response::Error { errno } => {
                        out.decision = Decision::Errno;
                        out.errno = Some(*errno);
                    }
                }
            }
        }
        outcomes.push(out);
    }
    let mut summary = Summary {
        total: outcomes.len(),
        allowed: 0,
        denied: 0,
        errno: 0,
        failed: 0,
        failures: BTreeMap::new(),
        total_latency_us: 0,
        outcomes,
    };
    for out in &summary.outcomes {
        match out.decision {
            Decision::Allowed => summary.allowed += 1,
            Decision::Denied => summary.denied += 1,
            Decision::Errno => summary.errno += 1,
            Decision::FailedClosed => summary.failed += 1,
        }
        if let Some(failure) = &out.failure {
            *summary
                .failures
                .entry(format!("{failure:?}").to_lowercase())
                .or_default() += 1;
        }
        summary.total_latency_us = summary.total_latency_us.saturating_add(out.latency_us);
    }
    Ok(summary)
}

pub fn parse_bounded(bytes: &[u8]) -> Result<Scenario, String> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(format!("input exceeds {MAX_INPUT_BYTES} byte limit"));
    }
    serde_json::from_slice(bytes).map_err(|e| format!("invalid scenario JSON: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scenario() -> Scenario {
        Scenario {
            listener: Listener {
                open: true,
                timeout_us: 40,
                fail_closed: true,
            },
            policy: Policy {
                rules: vec![Rule {
                    syscall: "openat".into(),
                    predicates: vec![Predicate {
                        arg: 2,
                        op: Compare::Eq,
                        value: 0,
                    }],
                    action: Action::Allow,
                    explanation: None,
                }],
                default: Action::Errno { errno: 13 },
            },
            requests: vec![SyscallRequest {
                id: 7,
                pid: 10,
                syscall: "openat".into(),
                args: vec![0, 0, 0],
            }],
            responses: BTreeMap::new(),
        }
    }

    #[test]
    fn argument_policy_matches_and_explains_with_deterministic_latency() {
        let first = simulate(&scenario()).unwrap();
        assert_eq!(first, simulate(&scenario()).unwrap());
        assert_eq!(first.outcomes[0].decision, Decision::Allowed);
        assert_eq!(first.outcomes[0].matched_rule, Some(0));
        assert_eq!(first.total_latency_us, 40);
    }

    #[test]
    fn invalid_errno_and_duplicate_ids_are_rejected() {
        let mut bad = scenario();
        bad.policy.default = Action::Errno { errno: 0 };
        assert!(simulate(&bad).is_err());
        let mut duplicate = scenario();
        duplicate.requests.push(duplicate.requests[0].clone());
        assert!(simulate(&duplicate).unwrap_err().contains("unique"));
    }
}
