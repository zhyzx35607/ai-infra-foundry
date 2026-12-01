use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_RULES: usize = 4096;
pub const MAX_ARGUMENT_BYTES: usize = 1_048_576;
pub const MAX_DEPTH: usize = 64;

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
        Self { max_calls_per_conversation, calls: BTreeMap::new(), seen: BTreeSet::new(), approvals: Vec::new() }
    }

    pub fn grant(&mut self, approval: Approval) { self.approvals.push(approval); }

    pub fn evaluate(&mut self, policy: &Policy, call: &ToolCall) -> Decision {
        let mut reasons = Vec::new();
        let mut outcome = Outcome::Allow;
        let mut redacted_fields = Vec::new();
        if policy.rules.len() > MAX_RULES {
            return Decision { outcome: Outcome::Deny, reasons: vec!["policy_rule_limit_exceeded".into()], redacted_fields, repeated: false, budget_remaining: None };
        }
        if serde_json::to_vec(&call.arguments).map_or(true, |v| v.len() > MAX_ARGUMENT_BYTES) || depth(&call.arguments) > MAX_DEPTH {
            return Decision { outcome: Outcome::Deny, reasons: vec!["malformed_or_oversized_arguments".into()], redacted_fields, repeated: false, budget_remaining: None };
        }
        if let Some(destination) = &call.destination {
            if host_matches(destination, &policy.denied_hosts) || network_matches(destination, &policy.denied_networks) {
                outcome = Outcome::Deny;
                reasons.push("destination_denied".into());
            } else if (!policy.allowed_hosts.is_empty() && !host_matches(destination, &policy.allowed_hosts)) || (!policy.allowed_networks.is_empty() && !network_matches(destination, &policy.allowed_networks)) {
                outcome = Outcome::Deny;
                reasons.push("destination_not_allowed".into());
            }
        }
        let key = call_key(call);
        let repeated = self.seen.contains(&key);
        let used = self.calls.get(&call.conversation).copied().unwrap_or(0);
        if used >= self.max_calls_per_conversation {
            outcome = Outcome::Deny;
            reasons.push("call_budget_exhausted".into());
        }
        if repeated { reasons.push("repeated_call".into()); }
        let mut rule_outcome = None;
        for rule in &policy.rules {
            if rule.identity.as_ref().is_some_and(|v| v != &call.identity) || rule.tool.as_ref().is_some_and(|v| v != &call.tool) { continue; }
            if let Some(key) = &rule.argument_key {
                let Some(value) = call.arguments.get(key) else { continue; };
                if rule.argument_equals.as_ref().is_some_and(|expected| expected != value) { continue; }
            }
            rule_outcome = Some(rule.outcome.clone());
            reasons.push(if rule.reason.is_empty() { format!("rule:{}", rule.id) } else { rule.reason.clone() });
            break;
        }
        if outcome != Outcome::Deny {
            outcome = rule_outcome.unwrap_or_else(|| policy.default.clone());
        }
        let mut approval = call.approval.clone();
        if let Some(index) = self.approvals.iter().position(|a| a.identity == call.identity && a.tool == call.tool && a.destination == call.destination && a.remaining_uses > 0) {
            let mut a = self.approvals.remove(index);
            a.remaining_uses -= 1;
            approval = Some(a);
        }
        if outcome == Outcome::ApprovalRequired && approval.as_ref().is_some_and(|a| a.identity == call.identity && a.tool == call.tool && a.destination == call.destination && a.remaining_uses > 0) {
            outcome = Outcome::Allow;
            reasons.push("scoped_approval_used".into());
        }
        if outcome == Outcome::Redact || !policy.sensitive_fields.is_empty() {
            redact(&mut call.arguments.clone(), &policy.sensitive_fields, "", &mut redacted_fields);
            if !redacted_fields.is_empty() { outcome = Outcome::Redact; reasons.push("sensitive_arguments_redacted".into()); }
        }
        *self.calls.entry(call.conversation.clone()).or_default() += 1;
        self.seen.insert(key);
        Decision { outcome, reasons, redacted_fields, repeated, budget_remaining: Some(self.max_calls_per_conversation.saturating_sub(used.saturating_add(1))) }
    }
}

fn depth(value: &Value) -> usize { match value { Value::Array(a) => 1 + a.iter().map(depth).max().unwrap_or(0), Value::Object(o) => 1 + o.values().map(depth).max().unwrap_or(0), _ => 0 } }
fn host_matches(destination: &str, patterns: &[String]) -> bool {
    let host = destination.split("//").nth(1).unwrap_or(destination).split('/').next().unwrap_or("").split(':').next().unwrap_or("").to_ascii_lowercase();
    patterns.iter().any(|p| { let p = p.to_ascii_lowercase(); host == p || host.strip_suffix(&p).is_some_and(|prefix| prefix.ends_with('.')) })
}
fn network_matches(destination: &str, patterns: &[String]) -> bool { patterns.iter().any(|p| destination == p) }
fn call_key(call: &ToolCall) -> String { format!("{}\0{}\0{}\0{}", call.identity, call.tool, call.destination.as_deref().unwrap_or(""), call.arguments) }
fn redact(value: &mut Value, sensitive: &BTreeSet<String>, path: &str, out: &mut Vec<String>) {
    match value {
        Value::Object(object) => redact_object(object, sensitive, path, out),
        Value::Array(values) => for (index, value) in values.iter_mut().enumerate() { redact(value, sensitive, &format!("{path}[{index}]"), out); },
        _ => {}
    }
}
fn redact_object(object: &mut Map<String, Value>, sensitive: &BTreeSet<String>, path: &str, out: &mut Vec<String>) {
    for (key, value) in object.iter_mut() {
        let current = if path.is_empty() { key.clone() } else { format!("{path}.{key}") };
        if sensitive.contains(key) { *value = Value::String("[REDACTED]".into()); out.push(current); } else { redact(value, sensitive, &current, out); }
    }
}

pub fn evaluate_trace(policy: &Policy, calls: impl IntoIterator<Item = ToolCall>, budget: u32) -> (Vec<Decision>, BTreeMap<String, u64>) {
    let mut context = Context::new(budget);
    let mut decisions = Vec::new();
    let mut metrics = BTreeMap::from([("deny".into(), 0), ("redact".into(), 0), ("approval_required".into(), 0)]);
    for call in calls { let decision = context.evaluate(policy, &call); let name = match decision.outcome { Outcome::Deny => "deny", Outcome::Redact => "redact", Outcome::ApprovalRequired => "approval_required", Outcome::Allow => "" }; if !name.is_empty() { *metrics.get_mut(name).expect("metric initialized") += 1; } decisions.push(decision); }
    (decisions, metrics)
}
