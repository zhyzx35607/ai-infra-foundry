use llm_batch_scheduler::{schedule, simulate, Outcome, Policy, Request, ServiceProfile};
fn profile() -> ServiceProfile {
    ServiceProfile {
        max_batch_tokens: 100,
        max_sequences: 2,
        max_request_tokens: 100,
        prefill_tokens_per_ms: 10,
        decode_tokens_per_ms: 10,
        launch_overhead_ms: 1,
    }
}
fn req(id: &str, priority: u8, deadline: u64, input: u32) -> Request {
    Request {
        id: id.into(),
        arrival_ms: 0,
        deadline_ms: deadline,
        input_tokens: input,
        output_tokens: 10,
        priority,
        model: "m".into(),
        adapter: None,
    }
}
#[test]
fn token_and_sequence_capacity_are_enforced() {
    let rs = vec![
        req("a", 1, 100, 40),
        req("b", 1, 100, 40),
        req("c", 1, 100, 40),
    ];
    let s = schedule(&rs, &profile(), Policy::EarliestDeadline).unwrap();
    assert!(s
        .batches
        .iter()
        .all(|b| b.tokens <= 100 && b.request_ids.len() <= 2));
    assert_eq!(s.decisions.len(), 3);
}
#[test]
fn priority_policy_orders_ties_deterministically() {
    let rs = vec![req("low", 1, 100, 10), req("high", 9, 100, 10)];
    let s = schedule(&rs, &profile(), Policy::Priority).unwrap();
    assert_eq!(s.batches[0].request_ids, vec!["high", "low"]);
}
#[test]
fn singleton_with_impossible_deadline_is_rejected() {
    let rs = vec![req("late", 1, 1, 50)];
    let s = schedule(&rs, &profile(), Policy::EarliestDeadline).unwrap();
    assert_eq!(s.decisions[0].outcome, Outcome::Rejected);
    assert_eq!(
        s.decisions[0].reason,
        "infeasible_deadline_even_as_singleton"
    );
}
#[test]
fn seeded_simulation_is_reproducible() {
    let p = profile();
    assert_eq!(
        simulate(42, 200, &p, Policy::BestFit).unwrap(),
        simulate(42, 200, &p, Policy::BestFit).unwrap()
    );
}

#[test]
fn delayed_request_names_the_previous_batch_as_its_cause() {
    let mut later = req("later", 1, 100, 10);
    later.arrival_ms = 1;
    let result = schedule(
        &[req("first", 1, 100, 40), later],
        &profile(),
        Policy::EarliestDeadline,
    )
    .unwrap();
    let delayed = result.decisions.iter().find(|d| d.id == "later").unwrap();
    assert_eq!(delayed.queue_latency_ms, Some(5));
    assert_eq!(delayed.reason, "waited_for_previous_batch_completion");
}
