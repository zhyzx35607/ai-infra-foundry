use std::collections::BTreeMap;
use telemetry_cardinality_analyzer::{analyze, AnalyzerOptions, CountMode};

#[test]
fn exact_count_normalization_budget_and_top_values() {
    let input = concat!(
        "{\"metric\":\"m\",\"attributes\":{\"route\":\" /A \"}}\n",
        "{\"metric\":\"m\",\"attributes\":{\"route\":\"/a\"}}\n",
        "{\"metric\":\"m\",\"attributes\":{\"route\":\"/b\"}}\n",
        "bad json\n"
    );
    let options = AnalyzerOptions {
        count_mode: CountMode::Exact,
        lowercase_values: true,
        budgets: BTreeMap::from([("m".to_owned(), 1)]),
        ..AnalyzerOptions::default()
    };
    let report = analyze(input.as_bytes(), &options).unwrap();
    assert_eq!(report.samples, 3);
    assert_eq!(report.malformed_samples, 1);
    assert_eq!(report.metrics[0].series_count, 2);
    assert_eq!(report.count_kind, "exact");
    assert_eq!(report.metrics[0].count_kind, "exact");
    assert!(report.metrics[0].over_budget);
    assert_eq!(report.metrics[0].attributes[0].distinct_values, 2);
    assert_eq!(report.metrics[0].attributes[0].top_values[0].value, "/a");
}

#[test]
fn hll_is_repeatable_and_rejects_oversized_lines() {
    let input = (0..2000)
        .map(|i| format!("{{\"metric\":\"m\",\"attributes\":{{\"id\":\"{i}\"}}}}\n"))
        .collect::<String>();
    let options = AnalyzerOptions {
        count_mode: CountMode::HyperLogLog { precision: 10 },
        ..AnalyzerOptions::default()
    };
    let a = analyze(input.as_bytes(), &options).unwrap();
    let b = analyze(input.as_bytes(), &options).unwrap();
    assert_eq!(
        serde_json::to_string(&a).unwrap(),
        serde_json::to_string(&b).unwrap()
    );
    assert_eq!(a.count_kind, "estimate");
    assert_eq!(
        a.estimator.as_deref(),
        Some("HyperLogLog (FNV-1a with SplitMix64 finalizer)")
    );
    assert_eq!(a.metrics[0].series_count, b.metrics[0].series_count);
    assert!((1800..2200).contains(&a.metrics[0].series_count));
    let tiny = AnalyzerOptions {
        max_line_bytes: 8,
        ..options
    };
    assert!(analyze(input.as_bytes(), &tiny).is_err());
}

#[test]
fn reports_joint_value_combinations_with_bounded_heavy_hitters() {
    let input = concat!(
        "{\"metric\":\"m\",\"attributes\":{\"region\":\"west\",\"route\":\"/a\"}}\n",
        "{\"metric\":\"m\",\"attributes\":{\"region\":\"west\",\"route\":\"/a\"}}\n",
        "{\"metric\":\"m\",\"attributes\":{\"region\":\"east\",\"route\":\"/b\"}}\n"
    );
    let options = AnalyzerOptions {
        count_mode: CountMode::Exact,
        max_tracked_values: 2,
        ..AnalyzerOptions::default()
    };
    let report = analyze(input.as_bytes(), &options).unwrap();
    let combinations = &report.metrics[0].top_combinations;
    assert_eq!(combinations.len(), 2);
    assert_eq!(combinations[0].samples, 2);
    assert_eq!(combinations[0].attributes["route"], "/a");
    assert_eq!(combinations[0].error_bound, 0);
}

#[test]
fn exact_output_is_deterministic_and_value_growth_is_capped() {
    let input = concat!(
        "{\"metric\":\"m\",\"attributes\":{\"id\":\"b\"}}\n",
        "{\"metric\":\"m\",\"attributes\":{\"id\":\"a\"}}\n",
        "{\"metric\":\"m\",\"attributes\":{\"id\":\"b\"}}\n"
    );
    let options = AnalyzerOptions {
        count_mode: CountMode::Exact,
        ..AnalyzerOptions::default()
    };
    let first = serde_json::to_string(&analyze(input.as_bytes(), &options).unwrap()).unwrap();
    let second = serde_json::to_string(&analyze(input.as_bytes(), &options).unwrap()).unwrap();
    assert_eq!(first, second);
    let bounded = AnalyzerOptions {
        max_exact_series: 1,
        ..options
    };
    assert!(analyze(input.as_bytes(), &bounded).is_err());
}
