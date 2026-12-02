use http_retry_policy_sim::{simulate, Jitter, Policy, Scenario};

fn scenario(seed: u64, failure_rate: f64) -> Scenario {
    Scenario {
        seed,
        requests: 8,
        deadline_ms: 2_000,
        servers: 2,
        capacity: 8,
        latency_mean_ms: 15,
        failure_rate,
    }
}

fn policy() -> Policy {
    Policy {
        name: "retry".into(),
        max_retries: 5,
        base_backoff_ms: 2,
        max_backoff_ms: 16,
        jitter: Jitter::Full,
        retry_budget: 0.25,
        idempotent: true,
        hedge_after_ms: None,
    }
}

#[test]
fn a_seed_reproduces_the_complete_report() {
    let input = scenario(42, 0.35);
    let policy = policy();
    let first = simulate(&input, &policy).unwrap();
    let second = simulate(&input, &policy).unwrap();

    assert_eq!(
        serde_json::to_string(&first).unwrap(),
        serde_json::to_string(&second).unwrap()
    );
}

#[test]
fn retry_budget_caps_amplification_and_non_idempotent_requests_are_not_retried() {
    let input = scenario(7, 1.0);
    let retrying = simulate(&input, &policy()).unwrap();
    assert_eq!(retrying.attempts, 10); // 8 originals plus floor(8 * 0.25) retries.
    assert_eq!(retrying.amplification, 1.25);

    let mut unsafe_retry = policy();
    unsafe_retry.idempotent = false;
    let single_attempt = simulate(&input, &unsafe_retry).unwrap();
    assert_eq!(single_attempt.attempts, input.requests);
    assert_eq!(single_attempt.amplification, 1.0);
}

#[test]
fn invalid_scenario_and_budget_values_are_rejected() {
    let mut input = scenario(1, 1.01);
    assert!(simulate(&input, &policy()).is_err());

    input.failure_rate = 0.0;
    let mut invalid_policy = policy();
    invalid_policy.retry_budget = f64::NAN;
    assert!(simulate(&input, &invalid_policy).is_err());
}
