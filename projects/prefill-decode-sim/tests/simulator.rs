use prefill_decode_sim::{generate, simulate, Config};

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
