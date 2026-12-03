use std::collections::BTreeMap;

use serde_json::{json, Value};
use tail_sampling_engine::{
    CompletionReason, EngineConfig, LateSpanPolicy, NamedPolicy, Sampler, SamplingPolicy, Span,
    SpanStatus, TenantBudget,
};

fn span(
    trace_id: &str,
    span_id: &str,
    tenant_id: &str,
    observed_at_ms: u64,
    sampled_end: bool,
    status: SpanStatus,
) -> Span {
    Span {
        trace_id: trace_id.into(),
        tenant_id: tenant_id.into(),
        span_id: span_id.into(),
        parent_span_id: None,
        timestamp_ms: observed_at_ms,
        observed_at_ms: Some(observed_at_ms),
        duration_ms: 1,
        status,
        attributes: BTreeMap::new(),
        sampled_end,
        estimated_bytes: None,
    }
}

fn config(policies: Vec<NamedPolicy>) -> EngineConfig {
    EngineConfig {
        policies,
        max_traces: 16,
        max_buffer_bytes: 1024 * 1024,
        trace_timeout_ms: 100,
        late_span_policy: LateSpanPolicy::Drop,
        max_closed_traces: 16,
        tenant_budgets: BTreeMap::new(),
    }
}

fn named(name: &str, policy: SamplingPolicy) -> NamedPolicy {
    NamedPolicy {
        name: name.into(),
        policy,
    }
}

#[test]
fn out_of_order_spans_are_grouped_until_the_end_marker() {
    let mut sampler = Sampler::new(config(vec![named("errors", SamplingPolicy::Error)])).unwrap();
    let mut child = span(
        "trace-a",
        "child",
        "tenant-a",
        100,
        false,
        SpanStatus::Error,
    );
    child.parent_span_id = Some("root".into());
    assert!(sampler.ingest_at(100, child).is_empty());

    let mut root = span("trace-a", "root", "tenant-a", 80, true, SpanStatus::Ok);
    root.duration_ms = 20;
    let decisions = sampler.ingest_at(110, root);

    assert_eq!(decisions.len(), 1);
    assert!(decisions[0].complete);
    assert!(decisions[0].sampled);
    assert_eq!(decisions[0].span_count, 2);
    assert_eq!(decisions[0].spans.as_ref().map(Vec::len), Some(2));
    assert_eq!(sampler.buffered_traces(), 0);
}

#[test]
fn missing_root_times_out_and_late_spans_follow_the_configured_policy() {
    let mut drop_config = config(Vec::new());
    drop_config.trace_timeout_ms = 20;
    let mut sampler = Sampler::new(drop_config).unwrap();
    sampler.ingest_at(
        1,
        span(
            "trace-late",
            "child",
            "tenant-a",
            1,
            false,
            SpanStatus::Unset,
        ),
    );

    let timeout = sampler.advance_time(21);
    assert_eq!(timeout.len(), 1);
    assert!(!timeout[0].complete);
    assert_eq!(timeout[0].span_count, 1);
    assert_eq!(sampler.buffered_traces(), 0);

    let late = sampler.ingest_at(
        22,
        span(
            "trace-late",
            "root",
            "tenant-a",
            22,
            true,
            SpanStatus::Unset,
        ),
    );
    assert_eq!(late.len(), 1);
    assert!(!late[0].sampled);

    let mut reopen_config = config(Vec::new());
    reopen_config.trace_timeout_ms = 20;
    reopen_config.late_span_policy = LateSpanPolicy::Reopen;
    let mut reopener = Sampler::new(reopen_config).unwrap();
    reopener.ingest_at(
        1,
        span(
            "trace-late",
            "child",
            "tenant-a",
            1,
            false,
            SpanStatus::Unset,
        ),
    );
    reopener.advance_time(21);
    assert!(reopener
        .ingest_at(
            22,
            span(
                "trace-late",
                "late-child",
                "tenant-a",
                22,
                false,
                SpanStatus::Unset
            ),
        )
        .is_empty());
    assert_eq!(reopener.buffered_traces(), 1);
    let completed = reopener.ingest_at(
        23,
        span(
            "trace-late",
            "late-root",
            "tenant-a",
            23,
            true,
            SpanStatus::Unset,
        ),
    );
    assert_eq!(completed.len(), 1);
    assert!(completed[0].complete);
    assert_eq!(completed[0].span_count, 2);
}

#[test]
fn new_spans_reset_idle_deadlines_and_expire_in_order() {
    let mut settings = config(Vec::new());
    settings.trace_timeout_ms = 20;
    let mut sampler = Sampler::new(settings).unwrap();
    sampler.ingest_at(
        1,
        span("trace-a", "a-1", "tenant-a", 1, false, SpanStatus::Unset),
    );
    assert_eq!(sampler.next_deadline_ms(), Some(21));
    sampler.ingest_at(
        10,
        span("trace-a", "a-2", "tenant-a", 0, false, SpanStatus::Unset),
    );
    assert_eq!(sampler.next_deadline_ms(), Some(30));
    sampler.ingest_at(
        15,
        span("trace-b", "b-1", "tenant-a", 15, false, SpanStatus::Unset),
    );

    assert!(sampler.advance_time(21).is_empty());
    assert_eq!(sampler.next_deadline_ms(), Some(30));
    let first_timeout = sampler.advance_time(30);
    assert_eq!(first_timeout.len(), 1);
    assert_eq!(first_timeout[0].trace_id, "trace-a");
    assert_eq!(sampler.buffered_traces(), 1);
    let second_timeout = sampler.advance_time(35);
    assert_eq!(second_timeout.len(), 1);
    assert_eq!(second_timeout[0].trace_id, "trace-b");
}

#[test]
fn a_matching_error_rule_overrides_a_nonmatching_probability_rule() {
    let rules = vec![
        named(
            "sample-none",
            SamplingPolicy::Probability {
                rate: 0.0,
                seed: 73,
            },
        ),
        named("keep-errors", SamplingPolicy::Error),
    ];
    let mut sampler = Sampler::new(config(rules)).unwrap();
    let decisions = sampler.ingest(span(
        "trace-error",
        "root",
        "tenant-a",
        10,
        true,
        SpanStatus::Error,
    ));

    assert_eq!(decisions.len(), 1);
    assert!(decisions[0].sampled);
    assert_eq!(decisions[0].winning_policy.as_deref(), Some("keep-errors"));
    assert_eq!(decisions[0].policies.len(), 2);
    assert!(!decisions[0].policies[0].matched);
    assert!(decisions[0].policies[1].matched);
}

#[test]
fn probability_decisions_are_stable_for_the_same_seed_and_trace() {
    let rules = vec![named(
        "coin-flip",
        SamplingPolicy::Probability {
            rate: 0.43,
            seed: 9_876,
        },
    )];
    let mut first = Sampler::new(config(rules.clone())).unwrap();
    let mut second = Sampler::new(config(rules)).unwrap();
    let make_trace = || span("stable-trace", "root", "tenant-a", 7, true, SpanStatus::Ok);

    let left = first.ingest(make_trace());
    let right = second.ingest(make_trace());
    assert_eq!(left[0].sampled, right[0].sampled);
    assert_eq!(left[0].policies, right[0].policies);
}

#[test]
fn latency_and_attribute_predicates_compose_with_all_semantics() {
    let policy = SamplingPolicy::All {
        policies: vec![
            SamplingPolicy::Latency { min_ms: 200 },
            SamplingPolicy::Attribute {
                key: "service.name".into(),
                equals: json!("checkout"),
            },
        ],
    };
    let mut sampler = Sampler::new(config(vec![named("slow-checkout", policy)])).unwrap();

    let mut matching = span("trace-match", "root", "tenant-a", 1, true, SpanStatus::Ok);
    matching.duration_ms = 250;
    matching
        .attributes
        .insert("service.name".into(), json!("checkout"));
    let retained = sampler.ingest(matching);
    assert!(retained[0].sampled);

    let mut nonmatching = span("trace-other", "root", "tenant-a", 2, true, SpanStatus::Ok);
    nonmatching.duration_ms = 250;
    nonmatching
        .attributes
        .insert("service.name".into(), json!("search"));
    let dropped = sampler.ingest(nonmatching);
    assert!(!dropped[0].sampled);
}

#[test]
fn tenant_budget_is_a_hard_cap_after_sampling_rules() {
    let mut settings = config(vec![named("errors", SamplingPolicy::Error)]);
    settings.tenant_budgets.insert(
        "tenant-a".into(),
        TenantBudget {
            limit: 1,
            window_ms: 100,
        },
    );
    let mut sampler = Sampler::new(settings).unwrap();
    let first = sampler.ingest(span(
        "trace-one",
        "root",
        "tenant-a",
        10,
        true,
        SpanStatus::Error,
    ));
    let second = sampler.ingest(span(
        "trace-two",
        "root",
        "tenant-a",
        11,
        true,
        SpanStatus::Error,
    ));

    assert!(first[0].sampled);
    assert!(!second[0].sampled);
    assert!(second[0].reason.contains("budget"));
    let other_tenant = sampler.ingest(span(
        "trace-other-tenant",
        "root",
        "tenant-b",
        12,
        true,
        SpanStatus::Error,
    ));
    assert!(other_tenant[0].sampled);
    let next_window = sampler.ingest(span(
        "trace-next-window",
        "root",
        "tenant-a",
        100,
        true,
        SpanStatus::Error,
    ));
    assert!(next_window[0].sampled);
}

#[test]
fn trace_and_byte_limits_bound_partial_state_and_report_overflow() {
    let mut settings = config(vec![named("errors", SamplingPolicy::Error)]);
    settings.max_traces = 1;
    settings.max_buffer_bytes = 1024;
    settings.trace_timeout_ms = 10_000;
    let mut sampler = Sampler::new(settings).unwrap();

    assert!(sampler
        .ingest_at(
            1,
            span("trace-old", "root", "tenant-a", 1, false, SpanStatus::Ok)
        )
        .is_empty());
    let evicted = sampler.ingest_at(
        2,
        span("trace-new", "root", "tenant-a", 2, false, SpanStatus::Ok),
    );
    assert_eq!(evicted.len(), 1);
    assert_eq!(evicted[0].trace_id, "trace-old");
    assert_eq!(evicted[0].completion, CompletionReason::Evicted);
    assert!(sampler.buffered_traces() <= 1);
    assert!(sampler.buffered_bytes() <= 1024);

    let mut huge = span("trace-huge", "root", "tenant-a", 3, false, SpanStatus::Ok);
    huge.attributes
        .insert("payload".into(), Value::String("x".repeat(2048)));
    let overflow = sampler.ingest_at(3, huge);
    assert!(overflow
        .iter()
        .any(|decision| decision.trace_id == "trace-huge"));
    assert!(sampler.buffered_traces() <= 1);
    assert!(sampler.buffered_bytes() <= 1024);
    assert!(sampler.metrics().overflow_spans > 0);

    let mut byte_settings = config(vec![named("errors", SamplingPolicy::Error)]);
    byte_settings.max_traces = 4;
    byte_settings.max_buffer_bytes = 1024;
    let mut byte_limited = Sampler::new(byte_settings).unwrap();
    byte_limited.ingest_at(
        1,
        span(
            "trace-byte-old",
            "root",
            "tenant-a",
            1,
            false,
            SpanStatus::Ok,
        ),
    );
    let pressure = byte_limited.ingest_at(
        2,
        span(
            "trace-byte-new",
            "root",
            "tenant-a",
            2,
            false,
            SpanStatus::Ok,
        ),
    );
    assert_eq!(pressure.len(), 1);
    assert_eq!(pressure[0].trace_id, "trace-byte-old");
    assert_eq!(pressure[0].completion, CompletionReason::Evicted);
    assert!(byte_limited.buffered_traces() <= 4);
    assert!(byte_limited.buffered_bytes() <= 1024);
    assert_eq!(byte_limited.metrics().overflow_evictions, 1);
}
