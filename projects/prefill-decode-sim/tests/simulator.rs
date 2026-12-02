use prefill_decode_sim::{generate, simulate, Config, Policy, Request};

#[test]
fn seeded_workload_is_reproducible_and_decode_capacity_preserves_prefill_rate() {
    let a = serde_json::to_vec(&generate(77, 50)).unwrap();
    let b = serde_json::to_vec(&generate(77, 50)).unwrap();
    assert_eq!(a, b);
    let workload = generate(77, 50);
    let one = simulate(
        workload.clone(),
        &Config {
            decode_workers: 1,
            ..Config::default()
        },
    )
    .unwrap();
    let many = simulate(
        workload,
        &Config {
            decode_workers: 8,
            ..Config::default()
        },
    )
    .unwrap();
    assert_eq!(one.prefill_service_rate, many.prefill_service_rate);
    assert!(many.mean_time_to_first_token_seconds <= one.mean_time_to_first_token_seconds);
}

fn request(id: &str, arrival: f64, prompt: u32, output: u32, deadline: Option<f64>) -> Request {
    Request {
        id: id.into(),
        arrival,
        prompt_tokens: prompt,
        output_tokens: output,
        deadline,
    }
}

#[test]
fn routing_policies_select_shared_or_separate_capacity_by_load() {
    let workload = vec![
        request("a", 0.0, 100, 100, None),
        request("b", 0.0, 100, 1, None),
    ];
    let config = |policy| Config {
        policy,
        prefill_workers: 2,
        decode_workers: 1,
        prefill_tokens_per_second: 10.0,
        decode_tokens_per_second: 10.0,
        queue_capacity: 8,
    };
    let shared = simulate(workload.clone(), &config(Policy::Shared)).unwrap();
    let separate = simulate(workload.clone(), &config(Policy::Separate)).unwrap();
    let aware = simulate(workload, &config(Policy::LoadAware)).unwrap();
    assert!(shared.makespan_seconds < separate.makespan_seconds);
    assert!(aware.makespan_seconds < separate.makespan_seconds);
}

#[test]
fn bounded_admission_rejects_overload_and_deadlines_are_counted() {
    let workload = vec![
        request("a", 0.0, 100, 100, Some(1.0)),
        request("b", 0.0, 100, 1, None),
        request("c", 0.0, 1, 1, None),
    ];
    let metrics = simulate(
        workload,
        &Config {
            prefill_workers: 1,
            decode_workers: 1,
            prefill_tokens_per_second: 1.0,
            decode_tokens_per_second: 1.0,
            queue_capacity: 1,
            ..Config::default()
        },
    )
    .unwrap();
    assert_eq!(metrics.rejected, 2);
    assert_eq!(metrics.deadline_misses, 1);
    assert_eq!(metrics.completed, 0);
    assert_eq!(metrics.prefill_utilization, 0.5);
    assert_eq!(metrics.mean_time_to_first_token_seconds, 101.0);
}
