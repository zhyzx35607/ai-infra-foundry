use std::collections::BTreeMap;

use otel_tail_sampler::{Config, Decision, Sampler, Span};

fn config() -> Config {
    Config {
        max_traces: 16,
        max_buffered_bytes: 1 << 20,
        max_spans_per_trace: 32,
        idle_timeout_ms: 100,
        keep_errors: true,
        latency_threshold_ms: None,
        attributes: BTreeMap::new(),
        sample_rate: 0.0,
        seed: 37,
    }
}

#[test]
fn span_json_parser_handles_escapes_and_rejects_malformed_records() {
    let encoded = r#"{"trace_id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","span_id":"bbbbbbbbbbbbbbbb","start_ms":0,"end_ms":2,"event_time_ms":3,"attributes":{"service":"check\u006fut","message":"quote: \" and slash: \\"},"extra":{"nested":[null,true,4]}}"#;
    let parsed = Span::from_json(encoded).expect("valid JSON span with unknown nested fields");
    assert_eq!(parsed.attributes["service"], "checkout");
    assert_eq!(parsed.attributes["message"], "quote: \" and slash: \\");
    assert!(Span::from_json(&encoded.replace("\"end_ms\":2", "\"end_ms\":-1")).is_err());
    assert!(
        Span::from_json(&encoded.replace("\"end_ms\":2,", "\"end_ms\":2,\"end_ms\":2,")).is_err()
    );
}

fn spans(jsonl: &str) -> Vec<Span> {
    jsonl
        .lines()
        .map(|line| Span::from_json(line).expect("fixture line must be a Span"))
        .collect()
}

fn replay(config: Config, fixture: &str) -> Vec<Decision> {
    let mut sampler = Sampler::new(config).expect("valid sampler config");
    let mut decisions = Vec::new();
    for span in spans(fixture) {
        decisions.extend(sampler.ingest(span).expect("valid fixture span"));
    }
    decisions.extend(sampler.finish());
    decisions
}

fn policy<'a>(decision: &'a Decision, name: &str) -> &'a otel_tail_sampler::PolicyDecision {
    decision
        .policies
        .iter()
        .find(|policy| policy.policy == name)
        .expect("decision includes an explanation for each configured policy")
}

#[test]
fn error_policy_wins_precedence_and_explains_other_matches() {
    let mut cfg = config();
    cfg.latency_threshold_ms = Some(1);
    cfg.attributes.insert("operation".into(), "write".into());
    cfg.sample_rate = 1.0;

    let decisions = replay(cfg, include_str!("../fixtures/error.jsonl"));
    assert_eq!(decisions.len(), 1);
    let decision = &decisions[0];
    assert!(decision.keep);
    assert_eq!(decision.span_count, 1);
    assert!(policy(decision, "error").matched);
    assert!(policy(decision, "latency").matched);
    assert!(policy(decision, "attributes").matched);
    assert!(policy(decision, "probabilistic").matched);
    assert_eq!(policy(decision, "error").reason, "error_status_present");
    assert_eq!(
        policy(decision, "latency").reason,
        "trace_duration_ms_10_meets_1"
    );
    assert_eq!(
        policy(decision, "attributes").reason,
        "matched_operation=write"
    );
    assert_eq!(
        policy(decision, "probabilistic").reason,
        "fallback_sampled_in"
    );
    let names: Vec<_> = decision
        .policies
        .iter()
        .map(|entry| entry.policy.as_str())
        .collect();
    assert_eq!(names, ["error", "latency", "attributes", "probabilistic"]);
}

#[test]
fn latency_threshold_retains_the_whole_trace() {
    let mut cfg = config();
    cfg.latency_threshold_ms = Some(200);

    let decisions = replay(cfg, include_str!("../fixtures/latency.jsonl"));
    assert_eq!(decisions.len(), 1);
    assert!(decisions[0].keep);
    assert_eq!(decisions[0].span_count, 2);
    assert!(policy(&decisions[0], "latency").matched);
    assert_eq!(
        policy(&decisions[0], "latency").reason,
        "trace_duration_ms_250_meets_200"
    );
    assert!(!policy(&decisions[0], "probabilistic").matched);
}

#[test]
fn attributes_survive_out_of_order_span_arrival_and_fallback_is_deterministic() {
    let mut attr_cfg = config();
    attr_cfg.attributes.insert("tier".into(), "gold".into());
    let out_of_order = replay(attr_cfg, include_str!("../fixtures/out-of-order.jsonl"));
    assert_eq!(out_of_order.len(), 1);
    assert!(out_of_order[0].keep);
    assert_eq!(out_of_order[0].span_count, 2);
    assert!(policy(&out_of_order[0], "attributes").matched);
    assert_eq!(
        policy(&out_of_order[0], "attributes").reason,
        "matched_tier=gold"
    );

    let mut fallback_cfg = config();
    fallback_cfg.sample_rate = 0.5;
    let fixture = include_str!("../fixtures/fallback.jsonl");
    let first = replay(fallback_cfg.clone(), fixture);
    let second = replay(fallback_cfg, fixture);
    assert_eq!(
        first, second,
        "seeded fallback decisions must replay identically"
    );
    assert_eq!(first.len(), 2);
    assert!(first
        .iter()
        .all(|decision| { decision.reason.contains("end_of_input") }));
    assert!(first.iter().any(|decision| decision.keep));
    assert!(first.iter().any(|decision| !decision.keep));
    assert!(first
        .iter()
        .all(|decision| policy(decision, "probabilistic").matched == decision.keep));
    assert!(first.iter().all(|decision| {
        policy(decision, "probabilistic")
            .reason
            .ends_with(if decision.keep {
                "sampled_in"
            } else {
                "sampled_out"
            })
    }));
}

#[test]
fn idle_timeout_decides_on_partial_trace_and_capacity_evicts_oldest() {
    let mut timeout_cfg = config();
    timeout_cfg.idle_timeout_ms = 10;
    let mut timeout_sampler = Sampler::new(timeout_cfg).expect("valid sampler config");
    timeout_sampler
        .ingest(spans(include_str!("../fixtures/error.jsonl")).remove(0))
        .expect("valid fixture span");
    let timed_out = timeout_sampler.advance_time(11);
    assert_eq!(timed_out.len(), 1);
    assert!(
        timed_out[0].keep,
        "an observed error keeps an incomplete trace"
    );
    assert!(timed_out[0].reason.to_lowercase().contains("timeout"));
    assert!(timed_out[0].incomplete);
    assert!(policy(&timed_out[0], "error").matched);

    let mut capacity_cfg = config();
    capacity_cfg.max_traces = 2;
    let mut capacity_sampler = Sampler::new(capacity_cfg).expect("valid sampler config");
    let mut decisions = Vec::new();
    for span in spans(include_str!("../fixtures/capacity.jsonl")) {
        decisions.extend(capacity_sampler.ingest(span).expect("valid fixture span"));
    }
    decisions.extend(capacity_sampler.finish());
    assert_eq!(decisions.len(), 3);
    let evicted = decisions
        .iter()
        .find(|decision| decision.reason.to_lowercase().contains("evict"))
        .expect("capacity pressure reports the evicted trace");
    assert_eq!(evicted.trace_id, "66666666666666666666666666666666");
    let stats = capacity_sampler.stats();
    assert_eq!(stats.memory_pressure_evictions, 1);
    assert_eq!(stats.received_spans, 3);
    assert_eq!(stats.buffered_traces, 0);
}
