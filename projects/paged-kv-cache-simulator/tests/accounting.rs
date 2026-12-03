use paged_kv_cache_simulator::{
    replay, seeded_workload, Admission, Config, Sequence, SharingPolicy, SimError,
};

fn seq(
    id: &str,
    prompt: u64,
    decode: u64,
    prefix: Option<&str>,
    prefix_tokens: u64,
    lifetime: u64,
) -> Sequence {
    Sequence {
        id: id.into(),
        arrival: 0,
        prompt_tokens: prompt,
        decode_tokens: decode,
        tokens_per_tick: 1,
        lifetime,
        shared_prefix: prefix.map(str::to_owned),
        shared_prefix_tokens: prefix_tokens,
    }
}
fn config(capacity_blocks: u64, block_tokens: u64, sharing: SharingPolicy) -> Config {
    Config {
        version: 1,
        capacity_blocks,
        block_tokens,
        sharing,
    }
}

#[test]
fn growth_and_completion_reclaim_blocks_and_count_internal_waste() {
    let m = replay(
        &config(4, 4, SharingPolicy::Disabled),
        vec![seq("a", 5, 3, None, 0, 1)],
    )
    .unwrap();
    assert_eq!(m.peak_blocks, 2);
    assert_eq!(m.peak_internal_waste_tokens, 3);
    assert_eq!(m.final_blocks, 0);
    assert_eq!(m.outcomes[0].final_tokens, 8);
}

#[test]
fn exact_prefix_saves_capacity_and_seeded_output_repeats() {
    let requests = vec![
        seq("a", 8, 0, Some("p"), 4, 5),
        seq("b", 8, 0, Some("p"), 4, 5),
    ];
    let m = replay(&config(3, 4, SharingPolicy::ExactPrefix), requests).unwrap();
    assert_eq!(m.admitted_sequences, 2);
    assert_eq!(m.peak_blocks, 3);
    assert_eq!(m.peak_occupied_tokens, 12);
    assert_eq!(m.final_blocks, 0);
    let a = replay(
        &config(80, 8, SharingPolicy::ExactPrefix),
        seeded_workload(991, 20),
    )
    .unwrap();
    let b = replay(
        &config(80, 8, SharingPolicy::ExactPrefix),
        seeded_workload(991, 20),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_string(&a).unwrap(),
        serde_json::to_string(&b).unwrap()
    );
}

#[test]
fn capacity_rejection_is_reported() {
    let m = replay(
        &config(1, 4, SharingPolicy::Disabled),
        vec![seq("a", 8, 0, None, 0, 4)],
    )
    .unwrap();
    assert_eq!(m.outcomes[0].admission, Admission::RejectedTooLarge);
    assert_eq!(m.allocation_failures, 1);
}

#[test]
fn partial_shared_prefix_only_reuses_complete_blocks() {
    let m = replay(
        &config(8, 4, SharingPolicy::ExactPrefix),
        vec![
            seq("a", 8, 0, Some("p"), 6, 5),
            seq("b", 8, 0, Some("p"), 6, 5),
        ],
    )
    .unwrap();

    // Six shared tokens cover one complete block; the partial second block is private.
    assert_eq!(m.peak_blocks, 3);
    assert_eq!(m.peak_resident_tokens, 12);
}

#[test]
fn shared_prefix_waste_uses_distinct_resident_tokens() {
    let m = replay(
        &config(8, 4, SharingPolicy::ExactPrefix),
        vec![
            seq("a", 10, 0, Some("p"), 8, 5),
            seq("b", 10, 0, Some("p"), 8, 5),
        ],
    )
    .unwrap();

    assert_eq!(m.peak_blocks, 4);
    assert_eq!(m.peak_internal_waste_tokens, 4);
    assert_eq!(m.peak_resident_tokens, 12);
}

#[test]
fn shared_prefix_key_requires_a_consistent_token_length() {
    let result = replay(
        &config(8, 4, SharingPolicy::ExactPrefix),
        vec![
            seq("a", 8, 0, Some("p"), 4, 5),
            seq("b", 8, 0, Some("p"), 5, 5),
        ],
    );

    assert!(matches!(result, Err(SimError::Invalid(_))));
}

#[test]
fn prompt_and_decode_token_overflow_is_rejected() {
    let result = replay(
        &config(8, 4, SharingPolicy::Disabled),
        vec![seq("a", u64::MAX, 1, None, 0, 5)],
    );

    assert_eq!(result, Err(SimError::Overflow));
}
