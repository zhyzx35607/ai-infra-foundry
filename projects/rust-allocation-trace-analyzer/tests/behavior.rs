use rust_allocation_trace_analyzer::{
    analyze_jsonl,
    generator::{generate_jsonl, Profile},
    AnalyzerConfig,
};

#[test]
fn reconstructs_peak_lifetimes_unmatched_frees_and_censored_allocations() {
    let input = concat!(
        "{\"seq\":0,\"time_ns\":0,\"op\":\"alloc\",\"id\":\"short\",\"size\":10,\"tag\":\"request\"}\n",
        "{\"seq\":1,\"time_ns\":5,\"op\":\"alloc\",\"id\":\"cache\",\"size\":20,\"tag\":\"cache\"}\n",
        "{\"seq\":2,\"time_ns\":10,\"op\":\"free\",\"id\":\"short\"}\n",
        "{\"seq\":3,\"time_ns\":15,\"op\":\"free\",\"id\":\"missing\"}\n",
    );
    let report = analyze_jsonl(
        input,
        AnalyzerConfig {
            short_lifetime_ns: 10,
            suspected_leak_age_ns: 10,
            ..AnalyzerConfig::default()
        },
    )
    .unwrap();

    assert_eq!(report.totals.peak_live_bytes, 30);
    assert_eq!(report.totals.allocated_bytes, 30);
    assert_eq!(
        report.totals.freed_bytes + report.totals.current_live_bytes,
        30
    );
    assert_eq!(report.totals.completed_lifetimes, 1);
    assert_eq!(report.totals.lifetime_ns_max, 10);
    assert_eq!(report.totals.short_lived_count, 1);
    assert_eq!(report.totals.current_live_bytes, 20);
    assert_eq!(report.diagnostics.unmatched_frees, 1);
    assert_eq!(report.diagnostics.missing_sequence_numbers, 0);
    assert_eq!(report.retention.live_allocations_at_end, 1);
    assert_eq!(report.retention.suspected_leak_bytes, 20);
    assert_eq!(report.retention.representative_long_lived[0].id, "cache");

    let request = report
        .per_tag
        .iter()
        .find(|item| item.key == "request")
        .unwrap();
    assert_eq!(request.metrics.allocated_bytes, 10);
    assert_eq!(request.metrics.freed_bytes, 10);
    let class = report
        .per_size_class
        .iter()
        .find(|item| item.key == "17-32")
        .unwrap();
    assert_eq!(class.metrics.current_live_bytes, 20);
}

#[test]
fn seeded_profiles_are_repeatable_and_preserve_byte_accounting() {
    let profiles = [
        Profile::Churn,
        Profile::Retained,
        Profile::Mixed,
        Profile::Incomplete,
    ];
    for profile in profiles {
        let first_trace = generate_jsonl(profile, 0x5eed, 24);
        let second_trace = generate_jsonl(profile, 0x5eed, 24);
        assert_eq!(first_trace, second_trace);
        let first = analyze_jsonl(&first_trace, AnalyzerConfig::default()).unwrap();
        let second = analyze_jsonl(&second_trace, AnalyzerConfig::default()).unwrap();
        assert_eq!(first.to_json_compact(), second.to_json_compact());
        assert_eq!(first.totals.allocation_count, 24);
        assert_eq!(
            first.totals.allocated_bytes,
            first.totals.freed_bytes + first.totals.current_live_bytes
        );
        assert_eq!(
            first.totals.allocation_count,
            first.totals.matched_free_count + first.totals.current_live_allocations
        );
        assert!(first.totals.peak_live_bytes >= first.totals.current_live_bytes);
        assert_eq!(first.diagnostics.unmatched_frees, 0);
        assert_eq!(first.diagnostics.sequence_gap_events, 0);
        assert_eq!(first.diagnostics.duplicate_sequences, 0);
        assert_eq!(first.diagnostics.out_of_order_sequences, 0);
        assert!(first.global_accounting_exact);
        let expected_open = if profile == Profile::Incomplete { 6 } else { 0 };
        assert_eq!(first.retention.live_allocations_at_end, expected_open);
    }

    let incomplete = generate_jsonl(Profile::Incomplete, 7, 80);
    let config = AnalyzerConfig {
        max_samples: 3,
        ..AnalyzerConfig::default()
    };
    let first = analyze_jsonl(&incomplete, config.clone()).unwrap();
    let second = analyze_jsonl(&incomplete, config).unwrap();
    assert_eq!(first.to_json_compact(), second.to_json_compact());
    assert!(first.retention.representatives_truncated);
    assert_eq!(
        first
            .retention
            .representative_long_lived
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        ["alloc-60", "alloc-61", "alloc-62"]
    );
}

#[test]
fn state_and_line_limits_are_reported_as_uncertain_without_unbounded_attribution() {
    let long_record = format!("{}\n", "x".repeat(101));
    let valid_prefix = concat!(
        "{\"seq\":0,\"time_ns\":0,\"op\":\"alloc\",\"id\":\"a\",\"size\":5,\"tag\":\"x\"}\n",
        "{\"seq\":2,\"time_ns\":2,\"op\":\"alloc\",\"id\":\"b\",\"size\":7,\"tag\":\"y\"}\n",
        "{\"seq\":3,\"time_ns\":3,\"op\":\"free\",\"id\":\"b\"}\n",
        "{\"seq\":3,\"time_ns\":2,\"op\":\"free\",\"id\":\"missing\"}\n",
        "{\"seq\":1,\"time_ns\":1,\"op\":\"alloc\",\"id\":\"c\",\"size\":2,\"tag\":\"z\"}\n"
    );
    let input = format!("{valid_prefix}{long_record}");
    let report = analyze_jsonl(
        &input,
        AnalyzerConfig {
            max_live_allocations: 1,
            max_groups: 0,
            max_line_bytes: 100,
            ..AnalyzerConfig::default()
        },
    )
    .unwrap();

    assert_eq!(report.diagnostics.allocations_ignored_state_limit, 2);
    assert_eq!(report.diagnostics.unmatched_frees, 2);
    assert_eq!(report.diagnostics.sequence_gap_events, 1);
    assert_eq!(report.diagnostics.missing_sequence_numbers, 1);
    assert_eq!(report.diagnostics.duplicate_sequences, 1);
    assert_eq!(report.diagnostics.out_of_order_sequences, 1);
    assert_eq!(report.diagnostics.timestamp_regressions, 2);
    assert_eq!(report.diagnostics.overlong_records, 1);
    assert!(!report.global_accounting_exact);
    assert!(!report.attribution_complete);
    assert!(report.per_tag.iter().all(|item| item.overflow_bucket));
    assert_eq!(report.totals.allocated_bytes, 5);
    assert_eq!(report.totals.current_live_bytes, 5);
}
