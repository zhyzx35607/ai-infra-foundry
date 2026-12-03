use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const MAX_INPUT_BYTES: usize = 1_048_576;
pub const MAX_REQUESTS: usize = 10_000;
pub const MAX_RULES: usize = 1_000;
pub const MAX_PREDICATES_PER_RULE: usize = 6;
pub const MAX_ERRNO: u16 = 4_095;
pub const EPERM: u16 = 1;

fn six_zeroes() -> [u64; 6] {
    [0; 6]
}

fn default_architecture() -> String {
    "x86_64".into()
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct SyscallRequest {
    pub id: u64,
    pub pid: u32,
    #[serde(default = "default_architecture")]
    pub architecture: String,
    #[serde(default)]
    pub syscall_number: i32,
    #[serde(default)]
    pub instruction_pointer: u64,
    pub syscall: String,
    #[serde(default = "six_zeroes")]
    pub args: [u64; 6],
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Listener {
    pub open: bool,
    pub timeout_us: u64,
    #[serde(default)]
    pub delivery_latency_us: u64,
    #[serde(default)]
    pub evaluation_latency_us: u64,
    #[serde(default)]
    pub response_latency_us: u64,
    pub fail_closed: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    #[serde(default)]
    pub rules: Vec<Rule>,
    pub default: Action,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub syscall: String,
    #[serde(default)]
    pub predicates: Vec<Predicate>,
    pub action: Action,
    #[serde(default)]
    pub explanation: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Predicate {
    pub arg: usize,
    pub op: Compare,
    pub value: u64,
    #[serde(default)]
    pub mask: Option<u64>,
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
    MaskedEq,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Allow,
    Deny,
    Errno { errno: u16 },
}

/// A broker response in the simulator's portable representation.
/// `error` carries a positive errno (1 through 4095); `continue` means the
/// kernel would execute the original syscall and `value` returns a broker value.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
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
pub enum RequestState {
    Created,
    Delivered,
    Evaluated,
    Responded,
    TimedOut,
    ListenerClosed,
    InvalidResponse,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct StateTransition {
    pub state: RequestState,
    pub at_us: u64,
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
    /// The response applied by the simulator, including a failure fallback.
    pub response: Option<Response>,
    /// A caller-supplied response is retained here when it is rejected.
    pub broker_response: Option<Response>,
    pub matched_rule: Option<usize>,
    pub explanation: String,
    pub latency_us: u64,
    pub lifecycle: Vec<StateTransition>,
    pub failure: Option<Failure>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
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
    pub failed_closed: usize,
    /// Number of requests that encountered a listener or response failure.
    pub failed: usize,
    pub failures: BTreeMap<String, usize>,
    pub total_latency_us: u64,
    pub max_latency_us: u64,
    pub outcomes: Vec<Outcome>,
}

struct PolicyMatch<'a> {
    action: &'a Action,
    rule_index: Option<usize>,
    explanation: String,
    rules_evaluated: usize,
}

struct OutcomeContext {
    request_id: u64,
    rule_index: Option<usize>,
    explanation: String,
    latency_us: u64,
    lifecycle: Vec<StateTransition>,
}

fn valid_action(action: &Action) -> bool {
    match action {
        Action::Errno { errno } => (1..=MAX_ERRNO).contains(errno),
        Action::Allow | Action::Deny => true,
    }
}

fn compare(predicate: &Predicate, actual: u64) -> bool {
    match predicate.op {
        Compare::Eq => actual == predicate.value,
        Compare::Ne => actual != predicate.value,
        Compare::Lt => actual < predicate.value,
        Compare::Le => actual <= predicate.value,
        Compare::Gt => actual > predicate.value,
        Compare::Ge => actual >= predicate.value,
        Compare::MaskedEq => {
            let mask = predicate.mask.unwrap_or_default();
            actual & mask == predicate.value
        }
    }
}

fn evaluate<'a>(policy: &'a Policy, request: &SyscallRequest) -> PolicyMatch<'a> {
    let mut rules_evaluated = 0;
    for (index, rule) in policy.rules.iter().enumerate() {
        rules_evaluated += 1;
        if rule.syscall == request.syscall
            && rule
                .predicates
                .iter()
                .all(|predicate| compare(predicate, request.args[predicate.arg]))
        {
            return PolicyMatch {
                action: &rule.action,
                rule_index: Some(index),
                explanation: rule
                    .explanation
                    .clone()
                    .unwrap_or_else(|| format!("rule {index} matched {}", rule.syscall)),
                rules_evaluated,
            };
        }
    }
    PolicyMatch {
        action: &policy.default,
        rule_index: None,
        explanation: "no rule matched; default action applied".into(),
        rules_evaluated,
    }
}

fn policy_response(action: &Action) -> Response {
    match action {
        Action::Allow => Response::Continue,
        Action::Deny => Response::Error { errno: EPERM },
        Action::Errno { errno } => Response::Error { errno: *errno },
    }
}

fn response_matches(action: &Action, response: &Response) -> bool {
    match (action, response) {
        (Action::Allow, Response::Continue | Response::Value { .. }) => true,
        (Action::Deny, Response::Error { errno }) => *errno == EPERM,
        (Action::Errno { errno: expected }, Response::Error { errno }) => {
            *errno == *expected && (1..=MAX_ERRNO).contains(errno)
        }
        _ => false,
    }
}

fn decision_for_action(action: &Action) -> (Decision, Option<u16>) {
    match action {
        Action::Allow => (Decision::Allowed, None),
        Action::Deny => (Decision::Denied, Some(EPERM)),
        Action::Errno { errno } => (Decision::Errno, Some(*errno)),
    }
}

fn outcome_for_response(
    action: &Action,
    response: Response,
    broker_response: Option<Response>,
    context: OutcomeContext,
) -> Outcome {
    let (decision, errno) = decision_for_action(action);
    Outcome {
        request_id: context.request_id,
        decision,
        errno,
        response: Some(response),
        broker_response,
        matched_rule: context.rule_index,
        explanation: context.explanation,
        latency_us: context.latency_us,
        lifecycle: context.lifecycle,
        failure: None,
    }
}

fn failure_outcome(
    scenario: &Scenario,
    failure: Failure,
    context: OutcomeContext,
    broker_response: Option<Response>,
) -> Outcome {
    let (decision, response, errno) = if scenario.listener.fail_closed {
        (
            Decision::FailedClosed,
            Response::Error { errno: EPERM },
            Some(EPERM),
        )
    } else {
        let fallback = policy_response(&scenario.policy.default);
        let (decision, errno) = decision_for_action(&scenario.policy.default);
        (decision, fallback, errno)
    };
    Outcome {
        request_id: context.request_id,
        decision,
        errno,
        response: Some(response),
        broker_response,
        matched_rule: context.rule_index,
        explanation: context.explanation,
        latency_us: context.latency_us,
        lifecycle: context.lifecycle,
        failure: Some(failure),
    }
}

fn transition(state: RequestState, at_us: u64) -> StateTransition {
    StateTransition { state, at_us }
}

impl Scenario {
    pub fn validate(&self) -> Result<(), String> {
        if self.requests.len() > MAX_REQUESTS {
            return Err(format!("request limit is {MAX_REQUESTS}"));
        }
        if self.policy.rules.len() > MAX_RULES {
            return Err(format!("rule limit is {MAX_RULES}"));
        }
        if !valid_action(&self.policy.default)
            || self
                .policy
                .rules
                .iter()
                .any(|rule| !valid_action(&rule.action))
        {
            return Err(format!("errno actions require errno in 1..={MAX_ERRNO}"));
        }
        for (index, rule) in self.policy.rules.iter().enumerate() {
            if rule.syscall.is_empty() {
                return Err(format!("rule {index} has an empty syscall name"));
            }
            if rule.predicates.len() > MAX_PREDICATES_PER_RULE {
                return Err(format!(
                    "rule {index} exceeds {MAX_PREDICATES_PER_RULE} predicates"
                ));
            }
            for predicate in &rule.predicates {
                if predicate.arg >= 6 {
                    return Err(format!("rule {index} argument index must be below 6"));
                }
                match (predicate.op, predicate.mask) {
                    (Compare::MaskedEq, Some(mask)) if predicate.value & !mask == 0 => {}
                    (Compare::MaskedEq, Some(_)) => {
                        return Err(format!(
                            "rule {index} masked_eq value must not set bits outside its mask"
                        ));
                    }
                    (Compare::MaskedEq, None) => {
                        return Err(format!("rule {index} masked_eq requires a mask"));
                    }
                    (_, Some(_)) => {
                        return Err(format!("rule {index} mask is only valid with masked_eq"));
                    }
                    (_, None) => {}
                }
            }
        }
        let mut ids = self
            .requests
            .iter()
            .map(|request| request.id)
            .collect::<Vec<_>>();
        ids.sort_unstable();
        if ids.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err("request ids must be unique".into());
        }
        for request in &self.requests {
            if request.pid == 0 || request.architecture.is_empty() || request.syscall.is_empty() {
                return Err(format!(
                    "request {} has an empty or invalid identity",
                    request.id
                ));
            }
            if request.syscall_number < 0 {
                return Err(format!(
                    "request {} syscall_number must be nonnegative",
                    request.id
                ));
            }
        }
        if self.responses.len() > self.requests.len() {
            return Err("response count cannot exceed request count".into());
        }
        if self
            .responses
            .keys()
            .any(|id| ids.binary_search(id).is_err())
        {
            return Err("responses must refer to a request id in the scenario".into());
        }
        Ok(())
    }
}

/// Replays each request independently. Timing is an estimate composed of
/// delivery + one configured evaluation cost per policy rule visited + response.
/// A timeout wins ties: completion at exactly `timeout_us` is timed out.
pub fn simulate(scenario: &Scenario) -> Result<Summary, String> {
    scenario.validate()?;
    let mut outcomes = Vec::with_capacity(scenario.requests.len());

    for request in &scenario.requests {
        let mut lifecycle = vec![transition(RequestState::Created, 0)];
        if !scenario.listener.open {
            lifecycle.push(transition(RequestState::ListenerClosed, 0));
            outcomes.push(failure_outcome(
                scenario,
                Failure::ListenerClosed,
                OutcomeContext {
                    request_id: request.id,
                    rule_index: None,
                    explanation: "listener is closed; configured failure policy applied".into(),
                    latency_us: 0,
                    lifecycle,
                },
                None,
            ));
            continue;
        }

        let policy_match = evaluate(&scenario.policy, request);
        let delivered_at = scenario.listener.delivery_latency_us;
        let evaluated_at = delivered_at.saturating_add(
            scenario
                .listener
                .evaluation_latency_us
                .saturating_mul(policy_match.rules_evaluated as u64),
        );
        let completed_at = evaluated_at.saturating_add(scenario.listener.response_latency_us);
        let timeout_at = scenario.listener.timeout_us;

        if delivered_at >= timeout_at {
            lifecycle.push(transition(RequestState::TimedOut, timeout_at));
            outcomes.push(failure_outcome(
                scenario,
                Failure::ListenerTimeout,
                OutcomeContext {
                    request_id: request.id,
                    rule_index: None,
                    explanation:
                        "listener timed out before request delivery; configured failure policy applied"
                            .into(),
                    latency_us: timeout_at,
                    lifecycle,
                },
                None,
            ));
            continue;
        }
        lifecycle.push(transition(RequestState::Delivered, delivered_at));

        if evaluated_at >= timeout_at {
            lifecycle.push(transition(RequestState::TimedOut, timeout_at));
            outcomes.push(failure_outcome(
                scenario,
                Failure::ListenerTimeout,
                OutcomeContext {
                    request_id: request.id,
                    rule_index: None,
                    explanation:
                        "listener timed out during policy evaluation; configured failure policy applied"
                            .into(),
                    latency_us: timeout_at,
                    lifecycle,
                },
                None,
            ));
            continue;
        }
        lifecycle.push(transition(RequestState::Evaluated, evaluated_at));

        if completed_at >= timeout_at {
            lifecycle.push(transition(RequestState::TimedOut, timeout_at));
            outcomes.push(failure_outcome(
                scenario,
                Failure::ListenerTimeout,
                OutcomeContext {
                    request_id: request.id,
                    rule_index: policy_match.rule_index,
                    explanation: format!(
                        "{}; listener timed out before response; configured failure policy applied",
                        policy_match.explanation
                    ),
                    latency_us: timeout_at,
                    lifecycle,
                },
                None,
            ));
            continue;
        }

        let broker_response = scenario.responses.get(&request.id).cloned();
        let response = broker_response
            .clone()
            .unwrap_or_else(|| policy_response(policy_match.action));
        if !response_matches(policy_match.action, &response) {
            lifecycle.push(transition(RequestState::InvalidResponse, completed_at));
            outcomes.push(failure_outcome(
                scenario,
                Failure::InvalidResponse,
                OutcomeContext {
                    request_id: request.id,
                    rule_index: policy_match.rule_index,
                    explanation: format!(
                        "{}; broker response violates the matched policy action; configured failure policy applied",
                        policy_match.explanation
                    ),
                    latency_us: completed_at,
                    lifecycle,
                },
                Some(response),
            ));
            continue;
        }

        lifecycle.push(transition(RequestState::Responded, completed_at));
        outcomes.push(outcome_for_response(
            policy_match.action,
            response,
            broker_response,
            OutcomeContext {
                request_id: request.id,
                rule_index: policy_match.rule_index,
                explanation: policy_match.explanation,
                latency_us: completed_at,
                lifecycle,
            },
        ));
    }

    let mut summary = Summary {
        total: outcomes.len(),
        allowed: 0,
        denied: 0,
        errno: 0,
        failed_closed: 0,
        failed: 0,
        failures: BTreeMap::new(),
        total_latency_us: 0,
        max_latency_us: 0,
        outcomes,
    };
    for outcome in &summary.outcomes {
        match outcome.decision {
            Decision::Allowed => summary.allowed += 1,
            Decision::Denied => summary.denied += 1,
            Decision::Errno => summary.errno += 1,
            Decision::FailedClosed => summary.failed_closed += 1,
        }
        if let Some(failure) = &outcome.failure {
            summary.failed += 1;
            let key = match failure {
                Failure::ListenerClosed => "listener_closed",
                Failure::ListenerTimeout => "listener_timeout",
                Failure::InvalidResponse => "invalid_response",
            };
            *summary.failures.entry(key.into()).or_default() += 1;
        }
        summary.total_latency_us = summary.total_latency_us.saturating_add(outcome.latency_us);
        summary.max_latency_us = summary.max_latency_us.max(outcome.latency_us);
    }
    Ok(summary)
}

pub fn parse_bounded(bytes: &[u8]) -> Result<Scenario, String> {
    if bytes.len() > MAX_INPUT_BYTES {
        return Err(format!("input exceeds {MAX_INPUT_BYTES} byte limit"));
    }
    serde_json::from_slice(bytes).map_err(|error| format!("invalid scenario JSON: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(id: u64, args: [u64; 6]) -> SyscallRequest {
        SyscallRequest {
            id,
            pid: 42,
            architecture: "x86_64".into(),
            syscall_number: 257,
            instruction_pointer: 0x400123,
            syscall: "openat".into(),
            args,
        }
    }

    fn scenario() -> Scenario {
        Scenario {
            listener: Listener {
                open: true,
                timeout_us: 100,
                delivery_latency_us: 5,
                evaluation_latency_us: 3,
                response_latency_us: 4,
                fail_closed: true,
            },
            policy: Policy {
                rules: vec![Rule {
                    syscall: "openat".into(),
                    predicates: vec![
                        Predicate {
                            arg: 2,
                            op: Compare::MaskedEq,
                            value: 0,
                            mask: Some(3),
                        },
                        Predicate {
                            arg: 0,
                            op: Compare::Eq,
                            value: 257,
                            mask: None,
                        },
                    ],
                    action: Action::Allow,
                    explanation: Some("read-only openat".into()),
                }],
                default: Action::Errno { errno: 13 },
            },
            requests: vec![request(7, [257, 0, 4, 0, 0, 0])],
            responses: BTreeMap::new(),
        }
    }

    #[test]
    fn ordered_argument_policy_and_masked_predicate_explain_the_result() {
        let mut scenario = scenario();
        scenario.policy.rules.insert(
            0,
            Rule {
                syscall: "openat".into(),
                predicates: vec![Predicate {
                    arg: 2,
                    op: Compare::Eq,
                    value: 1,
                    mask: None,
                }],
                action: Action::Deny,
                explanation: Some("write access blocked".into()),
            },
        );
        let result = simulate(&scenario).unwrap();
        let outcome = &result.outcomes[0];
        assert_eq!(outcome.decision, Decision::Allowed);
        assert_eq!(outcome.matched_rule, Some(1));
        assert_eq!(outcome.explanation, "read-only openat");
        assert_eq!(outcome.latency_us, 15);
        assert_eq!(
            outcome.lifecycle.last().unwrap().state,
            RequestState::Responded
        );
    }

    #[test]
    fn timeout_tie_closed_listener_and_fail_open_failures_are_counted() {
        let mut timeout = scenario();
        timeout.listener.timeout_us = 12;
        let timed_out = simulate(&timeout).unwrap();
        assert_eq!(timed_out.failed, 1);
        assert_eq!(timed_out.failed_closed, 1);
        assert_eq!(timed_out.failures["listener_timeout"], 1);
        assert_eq!(timed_out.total_latency_us, 12);
        assert_eq!(timed_out.outcomes[0].matched_rule, Some(0));
        assert_eq!(
            timed_out.outcomes[0]
                .lifecycle
                .iter()
                .map(|transition| transition.at_us)
                .collect::<Vec<_>>(),
            vec![0, 5, 8, 12]
        );

        let mut closed = scenario();
        closed.listener.open = false;
        closed.listener.fail_closed = false;
        let fallback = simulate(&closed).unwrap();
        assert_eq!(fallback.errno, 1);
        assert_eq!(fallback.failed, 1);
        assert_eq!(fallback.failed_closed, 0);
        assert_eq!(fallback.failures["listener_closed"], 1);
        assert_eq!(fallback.outcomes[0].decision, Decision::Errno);
    }

    #[test]
    fn rejects_invalid_policy_and_response_semantics() {
        let mut invalid_policy = scenario();
        invalid_policy.policy.default = Action::Errno { errno: 4096 };
        assert!(simulate(&invalid_policy).unwrap_err().contains("1..=4095"));

        let mut errno_one = scenario();
        errno_one.requests[0].syscall = "close".into();
        errno_one.policy.default = Action::Errno { errno: 1 };
        let errno_one_result = simulate(&errno_one).unwrap();
        assert_eq!(errno_one_result.errno, 1);
        assert_eq!(errno_one_result.denied, 0);

        let mut invalid_response = scenario();
        invalid_response
            .responses
            .insert(7, Response::Error { errno: 13 });
        let failed = simulate(&invalid_response).unwrap();
        assert_eq!(failed.failures["invalid_response"], 1);
        assert_eq!(failed.outcomes[0].decision, Decision::FailedClosed);
        assert_eq!(
            failed.outcomes[0].broker_response,
            Some(Response::Error { errno: 13 })
        );

        let mut invalid_predicate = scenario();
        invalid_predicate.policy.rules[0].predicates[0].mask = None;
        assert!(simulate(&invalid_predicate)
            .unwrap_err()
            .contains("masked_eq requires a mask"));
    }
}
