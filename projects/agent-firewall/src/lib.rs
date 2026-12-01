use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

pub const MAX_RULES: usize = 4096;
pub const MAX_ARGUMENT_BYTES: usize = 1_048_576;
pub const MAX_DEPTH: usize = 64;
pub const MAX_POLICY_PATTERN_BYTES: usize = 512;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub rules: Vec<Rule>,
    #[serde(default)]
    pub sensitive_fields: BTreeSet<String>,
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
    #[serde(default)]
    pub denied_hosts: Vec<String>,
    #[serde(default)]
    pub allowed_networks: Vec<String>,
    #[serde(default)]
    pub denied_networks: Vec<String>,
    #[serde(default)]
    pub default: Outcome,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub id: String,
    #[serde(default)]
    pub identity: Option<String>,
    #[serde(default)]
    pub tool: Option<String>,
    #[serde(default)]
    pub argument_key: Option<String>,
    #[serde(default)]
    pub argument_equals: Option<Value>,
    #[serde(default)]
    pub outcome: Outcome,
    #[serde(default)]
    pub reason: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    #[default]
    Allow,
    Deny,
    Redact,
    ApprovalRequired,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToolCall {
    pub identity: String,
    pub tool: String,
    pub arguments: Value,
    #[serde(default)]
    pub destination: Option<String>,
    #[serde(default)]
    pub conversation: String,
    #[serde(default)]
    pub approval: Option<Approval>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Approval {
    pub identity: String,
    pub tool: String,
    pub destination: Option<String>,
    pub remaining_uses: u32,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Decision {
    pub outcome: Outcome,
    pub reasons: Vec<String>,
    pub redacted_fields: Vec<String>,
    pub repeated: bool,
    pub budget_remaining: Option<u32>,
}

#[derive(Clone, Debug)]
pub struct Context {
    pub max_calls_per_conversation: u32,
    calls: BTreeMap<String, u32>,
    seen: BTreeSet<String>,
    approvals: Vec<Approval>,
}

impl Context {
    pub fn new(max_calls_per_conversation: u32) -> Self {
        Self {
            max_calls_per_conversation,
            calls: BTreeMap::new(),
            seen: BTreeSet::new(),
            approvals: Vec::new(),
        }
    }

    pub fn grant(&mut self, approval: Approval) {
        if approval.remaining_uses > 0 {
            self.approvals.push(approval);
        }
    }

    pub fn evaluate(&mut self, policy: &Policy, call: &ToolCall) -> Decision {
        if policy.rules.len() > MAX_RULES {
            return denial("policy_rule_limit_exceeded", false, None);
        }
        if policy_pattern_invalid(policy) {
            return denial("invalid_policy_pattern", false, None);
        }
        if serde_json::to_vec(&call.arguments).map_or(true, |v| v.len() > MAX_ARGUMENT_BYTES)
            || depth(&call.arguments) > MAX_DEPTH
        {
            return denial("malformed_or_oversized_arguments", false, None);
        }

        let used = self.calls.get(&call.conversation).copied().unwrap_or(0);
        let budget_remaining = Some(self.max_calls_per_conversation.saturating_sub(used.saturating_add(1)));
        let key = call_key(call);
        let repeated = self.seen.contains(&key);
        let mut reasons = Vec::new();
        let mut outcome = Outcome::Allow;
        let mut redacted_fields = Vec::new();

        // Precedence: malformed input, egress denial, exhausted budget, first matching rule, default.
        if let Some(destination) = &call.destination {
            if host_matches(destination, &policy.denied_hosts)
                || network_matches(destination, &policy.denied_networks)
            {
                outcome = Outcome::Deny;
                reasons.push("destination_denied".into());
            } else if (!policy.allowed_hosts.is_empty() && !host_matches(destination, &policy.allowed_hosts))
                || (!policy.allowed_networks.is_empty()
                    && !network_matches(destination, &policy.allowed_networks))
            {
                outcome = Outcome::Deny;
                reasons.push("destination_not_allowed".into());
            }
        }
        if used >= self.max_calls_per_conversation {
            outcome = Outcome::Deny;
            reasons.push("call_budget_exhausted".into());
        }
        if repeated {
            reasons.push("repeated_call".into());
        }

        if outcome != Outcome::Deny {
            let matching_rule = policy.rules.iter().find(|rule| rule_matches(rule, call));
            outcome = matching_rule.map_or_else(|| policy.default.clone(), |rule| {
                reasons.push(if rule.reason.is_empty() { format!("rule:{}", rule.id) } else { rule.reason.clone() });
                rule.outcome.clone()
            });
        }

        if outcome == Outcome::ApprovalRequired && self.consume_approval(call) {
            outcome = Outcome::Allow;
            reasons.push("scoped_approval_used".into());
        }

        if outcome == Outcome::Redact {
            redact(&mut call.arguments.clone(), &policy.sensitive_fields, "", &mut redacted_fields);
            // A redact outcome always reports at least its policy reason, even if no configured field matched.
            if !redacted_fields.is_empty() {
                reasons.push("sensitive_arguments_redacted".into());
            }
        } else if !policy.sensitive_fields.is_empty() {
            redact(&mut call.arguments.clone(), &policy.sensitive_fields, "", &mut redacted_fields);
            if !redacted_fields.is_empty() {
                outcome = Outcome::Redact;
                reasons.push("sensitive_arguments_redacted".into());
            }
        }

        *self.calls.entry(call.conversation.clone()).or_default() += 1;
        self.seen.insert(key);
        Decision { outcome, reasons, redacted_fields, repeated, budget_remaining }
    }

    fn consume_approval(&mut self, call: &ToolCall) -> bool {
        if let Some(index) = self.approvals.iter().position(|approval| approval_matches(approval, call)) {
            let approval = &mut self.approvals[index];
            approval.remaining_uses -= 1;
            if approval.remaining_uses == 0 {
                self.approvals.remove(index);
            }
            return true;
        }
        if let Some(approval) = call.approval.as_ref().filter(|approval| approval_matches(approval, call)) {
            if approval.remaining_uses > 0 {
                let mut stored = approval.clone();
                stored.remaining_uses -= 1;
                if stored.remaining_uses > 0 {
                    self.approvals.push(stored);
                }
                return true;
            }
        }
        false
    }
}

fn denial(reason: &str, repeated: bool, budget_remaining: Option<u32>) -> Decision {
    Decision {
        outcome: Outcome::Deny,
        reasons: vec![reason.into()],
        redacted_fields: Vec::new(),
        repeated,
        budget_remaining,
    }
}

fn rule_matches(rule: &Rule, call: &ToolCall) -> bool {
    if rule.identity.as_ref().is_some_and(|value| value != &call.identity)
        || rule.tool.as_ref().is_some_and(|value| value != &call.tool)
    {
        return false;
    }
    if let Some(key) = &rule.argument_key {
        let Some(value) = call.arguments.get(key) else { return false };
        if rule.argument_equals.as_ref().is_some_and(|expected| expected != value) {
            return false;
        }
    }
    true
}

fn approval_matches(approval: &Approval, call: &ToolCall) -> bool {
    approval.identity == call.identity
        && approval.tool == call.tool
        && approval.destination == call.destination
        && approval.remaining_uses > 0
}

fn policy_pattern_invalid(policy: &Policy) -> bool {
    policy.allowed_hosts.iter().chain(&policy.denied_hosts).any(|pattern| {
        pattern.is_empty() || pattern.len() > MAX_POLICY_PATTERN_BYTES || pattern.contains(['/', ':', '@'])
    }) || policy.allowed_networks.iter().chain(&policy.denied_networks).any(|pattern| {
        pattern.len() > MAX_POLICY_PATTERN_BYTES || parse_network(pattern).is_none()
    })
}

fn depth(value: &Value) -> usize {
    match value {
        Value::Array(values) => 1 + values.iter().map(depth).max().unwrap_or(0),
        Value::Object(values) => 1 + values.values().map(depth).max().unwrap_or(0),
        _ => 0,
    }
}

fn host_matches(destination: &str, patterns: &[String]) -> bool {
    let host = destination_host(destination);
    if host.is_empty() {
        return false;
    }
    patterns.iter().any(|pattern| {
        let pattern = pattern.to_ascii_lowercase();
        host == pattern || host.strip_suffix(&pattern).is_some_and(|prefix| prefix.ends_with('.'))
    })
}

fn destination_host(destination: &str) -> String {
    let authority = destination.split_once("://").map_or(destination, |(_, rest)| rest);
    let authority = authority.split(['/', '?', '#']).next().unwrap_or("");
    let authority = authority.rsplit('@').next().unwrap_or("");
    let host = if authority.starts_with('[') {
        authority.split_once(']').map_or("", |(host, _)| &host[1..])
    } else {
        authority.split(':').next().unwrap_or("")
    };
    host.trim_end_matches('.').to_ascii_lowercase()
}

#[derive(Clone, Copy)]
enum Network {
    V4(u32, u8),
    V6(u128, u8),
}

fn parse_network(pattern: &str) -> Option<Network> {
    let (address, prefix) = pattern.split_once('/').unwrap_or((pattern, ""));
    let ip: IpAddr = address.parse().ok()?;
    match ip {
        IpAddr::V4(ip) => {
            let prefix = if prefix.is_empty() { 32 } else { prefix.parse().ok()? };
            (prefix <= 32).then_some(Network::V4(u32::from(ip), prefix))
        }
        IpAddr::V6(ip) => {
            let prefix = if prefix.is_empty() { 128 } else { prefix.parse().ok()? };
            (prefix <= 128).then_some(Network::V6(u128::from(ip), prefix))
        }
    }
}

fn network_matches(destination: &str, patterns: &[String]) -> bool {
    let host = destination_host(destination);
    let Ok(ip) = host.parse::<IpAddr>() else { return false };
    patterns.iter().filter_map(|pattern| parse_network(pattern)).any(|network| match (network, ip) {
        (Network::V4(network, prefix), IpAddr::V4(ip)) => {
            let mask = if prefix == 0 { 0 } else { u32::MAX << (32 - prefix) };
            u32::from(ip) & mask == network & mask
        }
        (Network::V6(network, prefix), IpAddr::V6(ip)) => {
            let mask = if prefix == 0 { 0 } else { u128::MAX << (128 - prefix) };
            u128::from(ip) & mask == network & mask
        }
        _ => false,
    })
}

fn call_key(call: &ToolCall) -> String {
    let arguments = serde_json::to_vec(&call.arguments).unwrap_or_default();
    format!("{}\0{}\0{}\0{}", call.identity, call.tool, call.destination.as_deref().unwrap_or(""), String::from_utf8_lossy(&arguments))
}

fn redact(value: &mut Value, sensitive: &BTreeSet<String>, path: &str, output: &mut Vec<String>) {
    match value {
        Value::Object(object) => redact_object(object, sensitive, path, output),
        Value::Array(values) => for (index, value) in values.iter_mut().enumerate() {
            redact(value, sensitive, &format!("{path}[{index}]"), output);
        },
        _ => {}
    }
}

fn redact_object(object: &mut Map<String, Value>, sensitive: &BTreeSet<String>, path: &str, output: &mut Vec<String>) {
    for (key, value) in object.iter_mut() {
        let current = if path.is_empty() { key.clone() } else { format!("{path}.{key}") };
        if sensitive.contains(key) {
            *value = Value::String("[REDACTED]".into());
            output.push(current);
        } else {
            redact(value, sensitive, &current, output);
        }
    }
}

pub fn evaluate_trace(policy: &Policy, calls: impl IntoIterator<Item = ToolCall>, budget: u32) -> (Vec<Decision>, BTreeMap<String, u64>) {
    let mut context = Context::new(budget);
    let mut decisions = Vec::new();
    let mut metrics = BTreeMap::from([("deny".into(), 0), ("redact".into(), 0), ("approval_required".into(), 0)]);
    for call in calls {
        let decision = context.evaluate(policy, &call);
        let metric = match decision.outcome {
            Outcome::Deny => Some("deny"),
            Outcome::Redact => Some("redact"),
            Outcome::ApprovalRequired => Some("approval_required"),
            Outcome::Allow => None,
        };
        if let Some(name) = metric { *metrics.get_mut(name).expect("metric initialized") += 1; }
        decisions.push(decision);
    }
    (decisions, metrics)
}
