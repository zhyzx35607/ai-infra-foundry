use agent_firewall::{evaluate_trace, Approval, Context, Outcome, Policy, ToolCall};
use std::collections::BTreeSet;

fn policy() -> Policy { serde_json::from_str(include_str!("../fixtures/policy.json")).unwrap() }
fn call(tool: &str, identity: &str, arguments: serde_json::Value) -> ToolCall { ToolCall { identity: identity.into(), tool: tool.into(), arguments, destination: None, conversation: "session".into(), approval: None } }

#[test]
fn precedence_redaction_and_stateful_approval_are_deterministic() {
    let policy = policy();
    let mut context = Context::new(5);
    let denied = context.evaluate(&policy, &call("shell", "admin", serde_json::json!({})));
    assert_eq!(denied.outcome, Outcome::Deny);
    let mut mail = call("mail", "alice", serde_json::json!({"token":"secret"}));
    let first = context.evaluate(&policy, &mail);
    mail.arguments = serde_json::json!({"token":"secret"});
    let second = context.evaluate(&policy, &mail);
    assert_eq!(first.outcome, second.outcome);
    assert_eq!(first.redacted_fields, second.redacted_fields);
    assert!(!first.repeated);
    assert!(second.repeated);
    assert_eq!(first.outcome, Outcome::Redact);
    assert_eq!(first.redacted_fields, vec!["token"]);
    let mut fetch = call("fetch", "alice", serde_json::json!({}));
    let pending = context.evaluate(&policy, &fetch);
    assert_eq!(pending.outcome, Outcome::ApprovalRequired);
    fetch.approval = Some(Approval { identity: "alice".into(), tool: "fetch".into(), destination: None, remaining_uses: 1 });
    assert_eq!(context.evaluate(&policy, &fetch).outcome, Outcome::Allow);
}

#[test]
fn egress_malformed_inputs_and_budget_are_denied() {
    let policy = policy();
    let mut context = Context::new(1);
    let mut call = call("fetch", "alice", serde_json::json!({}));
    call.destination = Some("https://example.org/path".into());
    assert_eq!(context.evaluate(&policy, &call).outcome, Outcome::ApprovalRequired);
    assert_eq!(context.evaluate(&policy, &call).outcome, Outcome::Deny);
    call.destination = None;
    call.arguments = serde_json::json!("x").to_string().repeat(1_000_000).into();
    assert_eq!(context.evaluate(&policy, &call).outcome, Outcome::Deny);
    call.arguments = serde_json::json!({});
    assert_eq!(context.evaluate(&policy, &call).outcome, Outcome::Deny);
}

#[test]
fn trace_metrics_count_final_outcomes() {
    let mut policy = policy();
    policy.sensitive_fields = BTreeSet::new();
    let calls = vec![call("fetch", "alice", serde_json::json!({}))];
    let (decisions, metrics) = evaluate_trace(&policy, calls, 2);
    assert_eq!(decisions[0].outcome, Outcome::ApprovalRequired);
    assert_eq!(metrics["approval_required"], 1);
}

#[test]
fn cidr_egress_and_rule_precedence_are_explicit() {
    let mut policy = policy();
    policy.allowed_hosts.clear();
    policy.allowed_networks = vec!["203.0.113.0/24".into()];
    let mut context = Context::new(5);
    let mut call = call("fetch", "alice", serde_json::json!({}));
    call.destination = Some("https://203.0.113.42/path".into());
    assert_eq!(context.evaluate(&policy, &call).outcome, Outcome::ApprovalRequired);
    call.destination = Some("https://203.0.114.42/path".into());
    assert_eq!(context.evaluate(&policy, &call).outcome, Outcome::Deny);
}

#[test]
fn scoped_context_approval_is_consumed_once() {
    let policy = policy();
    let mut context = Context::new(5);
    context.grant(Approval { identity: "alice".into(), tool: "fetch".into(), destination: None, remaining_uses: 1 });
    let call = call("fetch", "alice", serde_json::json!({}));
    assert_eq!(context.evaluate(&policy, &call).outcome, Outcome::Allow);
    assert_eq!(context.evaluate(&policy, &call).outcome, Outcome::ApprovalRequired);
}
