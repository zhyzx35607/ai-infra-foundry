use llm_batch_scheduler::{simulate, simulate_requests, Metrics, Policy, Request, ServiceProfile};
use std::process::Command;
fn profile(kv: u64) -> ServiceProfile {
    ServiceProfile {
        max_batch_tokens: 200,
        max_sequences: 2,
        max_request_tokens: 200,
        prefill_tokens_per_ms: 10,
        decode_tokens_per_ms: 2,
        launch_overhead_ms: 0,
        kv_tokens: kv,
    }
}
fn req(id: &str, arrival: u64, deadline: u64, input: u32, output: u32) -> Request {
    Request {
        id: id.into(),
        arrival_ms: arrival,
        deadline_ms: deadline,
        input_tokens: input,
        output_tokens: output,
        priority: 5,
        model: "m".into(),
        adapter: None,
    }
}
fn completed(m: &Metrics) -> u64 {
    m.results.iter().filter(|r| r.admitted).count() as u64
}
#[test]
fn empty_workload_is_well_defined() {
    let m = simulate_requests(1, &[], &profile(100), Policy::Fifo).unwrap();
    assert_eq!(m.completed, 0);
    assert_eq!(m.throughput_per_second, 0);
}
#[test]
fn kv_saturation_delays_admission_until_memory_is_freed() {
    let r = [req("a", 0, 100, 40, 20), req("b", 0, 100, 40, 20)];
    let m = simulate_requests(1, &r, &profile(70), Policy::Fifo).unwrap();
    assert_eq!(m.completed, 2);
    assert!(m.results.iter().any(|x| x.queue_delay_ms > 0));
}
#[test]
fn deadline_misses_are_counted() {
    let m =
        simulate_requests(1, &[req("late", 0, 1, 10, 10)], &profile(100), Policy::Fifo).unwrap();
    assert_eq!(m.deadline_misses, 1);
}
#[test]
fn reports_and_seeded_sweeps_are_reproducible() {
    let p = profile(1000);
    assert_eq!(
        simulate(42, 200, &p, Policy::DeadlineAware).unwrap(),
        simulate(42, 200, &p, Policy::DeadlineAware).unwrap()
    );
}
#[test]
fn increasing_capacity_does_not_reduce_completed_count() {
    let r: Vec<_> = (0..20)
        .map(|i| req(&format!("r{i}"), 0, 1000, 10, 20))
        .collect();
    let low = simulate_requests(5, &r, &profile(30), Policy::Fifo).unwrap();
    let high = simulate_requests(5, &r, &profile(100), Policy::Fifo).unwrap();
    assert!(completed(&high) >= completed(&low));
}
#[test]
fn preemption_preserves_progress_for_urgent_work() {
    let mut a = req("long", 0, 1000, 10, 100);
    a.priority = 1;
    let mut b = req("urgent", 5, 100, 10, 2);
    b.priority = 9;
    let m = simulate_requests(1, &[a, b], &profile(130), Policy::DeadlineAware).unwrap();
    assert!(m.preemptions > 0);
    assert_eq!(m.completed, 2);
}
#[test]
fn duplicate_ids_are_rejected() {
    let request = req("same", 0, 10, 2, 2);
    assert!(simulate_requests(1, &[request.clone(), request], &profile(20), Policy::Fifo).is_err());
}
#[test]
fn seeded_cli_output_is_byte_stable() {
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_llm-batch-scheduler"))
            .args([
                "benchmark",
                "--seed",
                "73",
                "--requests",
                "32",
                "--policy",
                "deadline_aware",
            ])
            .output()
            .unwrap()
    };
    let first = run();
    let second = run();
    assert!(first.status.success());
    assert_eq!(first.stdout, second.stdout);
}
