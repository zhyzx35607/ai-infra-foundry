use inference_replica_capacity_planner::{plan, Distribution, ScenarioReport, WorkloadSpec};
use std::fs;

fn fixture() -> WorkloadSpec {
    serde_json::from_str(
        &fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/examples/baseline.json"
        ))
        .unwrap(),
    )
    .unwrap()
}

fn assert_conserved(scenario: &ScenarioReport) {
    assert!(scenario.demand_conserved);
    assert!(scenario.token_demand_conserved);
    assert_eq!(
        scenario.offered_requests,
        scenario.served_requests + scenario.unmet_requests
    );
    assert_eq!(
        scenario.offered_prompt_tokens,
        scenario.served_prompt_tokens + scenario.unmet_prompt_tokens
    );
    assert_eq!(
        scenario.offered_output_tokens,
        scenario.served_output_tokens + scenario.unmet_output_tokens
    );
    for interval in &scenario.intervals {
        assert!(interval.demand_conserved);
        assert!(interval.token_demand_conserved);
        assert_eq!(
            u64::from(interval.trace.demand_requests),
            interval
                .replicas
                .iter()
                .map(|r| u64::from(r.requests))
                .sum::<u64>()
                + u64::from(interval.unmet_requests)
        );
        assert_eq!(
            interval.trace.prompt_tokens,
            interval
                .replicas
                .iter()
                .map(|r| r.prompt_tokens)
                .sum::<u64>()
                + interval.unmet_prompt_tokens
        );
        assert_eq!(
            interval.trace.output_tokens,
            interval
                .replicas
                .iter()
                .map(|r| r.output_tokens)
                .sum::<u64>()
                + interval.unmet_output_tokens
        );
    }
}

#[test]
fn seeded_trace_and_placement_are_deterministic_and_conserve_every_scenario() {
    let spec = fixture();
    let first = plan(&spec).unwrap();
    let second = plan(&spec).unwrap();
    assert_eq!(
        serde_json::to_string(&first).unwrap(),
        serde_json::to_string(&second).unwrap()
    );
    assert_conserved(&first.baseline);
    for scenario in &first.failures {
        assert_conserved(scenario);
    }
}

#[test]
fn final_partial_interval_uses_its_actual_duration_for_capacity() {
    let mut spec = fixture();
    spec.duration_seconds = 11;
    spec.interval_seconds = 10;
    spec.arrival_rate_per_second = 1.0;
    spec.prompt_tokens = Distribution::Fixed { value: 10 };
    spec.output_tokens = Distribution::Fixed { value: 10 };
    spec.constraints.max_utilization = 1.0;
    for replica in &mut spec.replicas {
        replica.requests_per_second = 1.0;
        replica.prefill_tokens_per_second = 1_000.0;
        replica.decode_tokens_per_second = 1_000.0;
    }

    let report = plan(&spec).unwrap();
    let last = &report.baseline.intervals[1];
    assert_eq!(last.trace.duration_seconds, 1);
    assert_eq!(last.trace.demand_requests, 1);
    assert_eq!(last.replicas.iter().map(|r| r.requests).sum::<u32>(), 1);
    assert_eq!(
        last.replicas
            .iter()
            .map(|r| r.request_utilization)
            .fold(0.0, f64::max),
        1.0
    );
}

#[test]
fn sampled_oversize_requests_keep_their_exact_token_demand_unmet() {
    let mut spec = fixture();
    spec.seed = 42;
    spec.duration_seconds = 1;
    spec.interval_seconds = 1;
    spec.arrival_rate_per_second = 100.0;
    spec.prompt_tokens = Distribution::Uniform { min: 1, max: 100 };
    spec.output_tokens = Distribution::Fixed { value: 1 };
    spec.constraints.max_prompt_tokens = 90;
    spec.replicas.truncate(1);
    spec.replicas[0].requests_per_second = 1_000.0;
    spec.replicas[0].prefill_tokens_per_second = 100_000.0;
    spec.replicas[0].decode_tokens_per_second = 100_000.0;

    let report = plan(&spec).unwrap();
    let interval = &report.baseline.intervals[0];
    assert!(interval.trace.oversized_requests > 0);
    assert_eq!(interval.unmet_requests, interval.trace.oversized_requests);
    assert!(
        interval.unmet_prompt_tokens >= u64::from(interval.trace.oversized_requests) * 91,
        "each request above the prompt limit must retain its sampled token count"
    );
    assert!(interval
        .unmet_reasons
        .iter()
        .any(|reason| reason == "prompt token limit"));
    assert_conserved(&report.baseline);
}

#[test]
fn domain_loss_reports_candidate_constraints_and_remaining_request_headroom() {
    let mut spec = fixture();
    spec.arrival_rate_per_second = 10.0;
    spec.prompt_tokens = Distribution::Fixed { value: 1_000 };
    spec.output_tokens = Distribution::Fixed { value: 100 };
    for replica in &mut spec.replicas {
        replica.requests_per_second = 20.0;
        replica.prefill_tokens_per_second = 5_000.0;
        replica.decode_tokens_per_second = 5_000.0;
    }

    let report = plan(&spec).unwrap();
    let failed = report
        .failures
        .iter()
        .find(|scenario| scenario.failed_domain.as_deref() == Some("zone-a"))
        .unwrap();
    assert_eq!(failed.lost_replicas, vec!["r1".to_string()]);
    assert!(failed.unmet_requests > 0);
    assert!(!failed.feasible);
    assert!(failed.spare_requests_per_second > 0.0);
    assert!(failed.intervals.iter().any(|interval| {
        interval
            .unmet_reasons
            .iter()
            .any(|reason| reason == "r2: prefill throughput utilization")
    }));
    assert_conserved(failed);
}

#[test]
fn live_context_memory_and_latency_limits_explain_unmet_requests() {
    let mut memory_spec = fixture();
    memory_spec.duration_seconds = 1;
    memory_spec.interval_seconds = 1;
    memory_spec.arrival_rate_per_second = 20.0;
    memory_spec.prompt_tokens = Distribution::Fixed { value: 10 };
    memory_spec.output_tokens = Distribution::Fixed { value: 10 };
    memory_spec.constraints.max_utilization = 1.0;
    memory_spec.replicas.truncate(1);
    let replica = &mut memory_spec.replicas[0];
    replica.requests_per_second = 100.0;
    replica.prefill_tokens_per_second = 1_000.0;
    replica.decode_tokens_per_second = 1_000.0;
    replica.fixed_memory_gib = 1.0;
    replica.memory_gib = 1.15;
    replica.kv_gib_per_token = 0.005;

    let memory_report = plan(&memory_spec).unwrap();
    let interval = &memory_report.baseline.intervals[0];
    assert!(interval.unmet_requests > 0);
    assert!(interval
        .unmet_reasons
        .iter()
        .any(|reason| reason == "r1: KV memory capacity"));
    assert!(interval.replicas[0]
        .explanation
        .iter()
        .any(|reason| reason.contains("rejected by KV memory capacity")));

    let mut latency_spec = memory_spec;
    latency_spec.constraints.max_latency_ms = 100.0;
    let latency_report = plan(&latency_spec).unwrap();
    let interval = &latency_report.baseline.intervals[0];
    assert_eq!(interval.unmet_requests, interval.trace.demand_requests);
    assert!(interval
        .unmet_reasons
        .iter()
        .any(|reason| reason == "r1: latency budget"));
}
