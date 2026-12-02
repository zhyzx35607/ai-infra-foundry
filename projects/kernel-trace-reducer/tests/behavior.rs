use kernel_trace_reducer::{analyze, analyze_with_unit, Limits};
use std::io::Cursor;

#[test]
fn normalizes_and_aggregates_complete_and_matched_events() {
    let input = concat!(
        "{\"name\":\"matmul\",\"cat\":\"gpu\",\"ph\":\"X\",\"pid\":1,\"tid\":2,\"ts\":0,\"dur\":5}\n",
        "{\"name\":\"copy\",\"cat\":\"gpu\",\"ph\":\"B\",\"pid\":1,\"tid\":2,\"ts\":5}\n",
        "{\"name\":\"copy\",\"cat\":\"gpu\",\"ph\":\"E\",\"pid\":1,\"tid\":2,\"ts\":9}\n");
    let report = analyze(Cursor::new(input), &Limits::default());
    assert_eq!(report.intervals, 2);
    assert_eq!(report.critical_path_us, 9.0);
    assert_eq!(report.overlap.peak_concurrency, 1);
    assert_eq!(report.kernels.iter().map(|k| k.count).sum::<usize>(), 2);
}

#[test]
fn malformed_and_resource_limits_are_reported() {
    let input = "{bad}\n{\"name\":\"x\",\"ph\":\"X\",\"ts\":0,\"dur\":1}\n";
    let limits = Limits {
        max_record_bytes: 200,
        max_events: 1,
        max_nesting: 3,
        max_diagnostics: 1,
    };
    let report = analyze(Cursor::new(input), &limits);
    assert_eq!(report.intervals, 1);
    assert_eq!(report.diagnostics[0].kind, "malformed_json");
}

#[test]
fn exact_reference_fixture_has_stable_path_and_overlap() {
    let report = analyze(
        Cursor::new(include_str!("../fixtures/reference.jsonl")),
        &Limits::default(),
    );
    assert_eq!(report.intervals, 3);
    assert_eq!(
        report
            .kernels
            .iter()
            .map(|kernel| kernel.total_duration_us)
            .sum::<f64>(),
        9.0
    );
    assert_eq!(report.overlap.overlapping_time_us, 3.0);
    assert_eq!(report.overlap.peak_concurrency, 2);
    assert_eq!(report.critical_path_us, 6.0);
    assert_eq!(
        report
            .critical_path
            .iter()
            .map(|event| event.name.as_str())
            .collect::<Vec<_>>(),
        ["A", "C"]
    );
}

#[test]
fn record_nesting_and_event_limits_are_enforced() {
    let input = concat!(
        "{\"args\":{\"nested\":{\"deep\":true}}}\n",
        "{\"name\":\"first\",\"ph\":\"X\",\"ts\":0,\"dur\":1}\n",
        "{\"name\":\"second\",\"ph\":\"X\",\"ts\":1,\"dur\":1}\n"
    );
    let limits = Limits {
        max_record_bytes: 200,
        max_events: 1,
        max_nesting: 2,
        max_diagnostics: 8,
    };
    let report = analyze(Cursor::new(input), &limits);
    assert_eq!(report.intervals, 1);
    assert!(report
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.kind == "nesting_limit"));
    assert!(report
        .diagnostics
        .iter()
        .any(|diagnostic| diagnostic.kind == "event_limit"));
}

#[test]
fn metadata_and_timestamp_units_are_normalized() {
    let input = concat!(
        "{\"name\":\"process_name\",\"ph\":\"M\",\"pid\":9,\"args\":{\"name\":\"worker\"}}\n",
        "{\"name\":\"thread_name\",\"ph\":\"M\",\"pid\":9,\"tid\":4,\"args\":{\"name\":\"cuda:0\"}}\n",
        "{\"name\":\"launch\",\"ph\":\"X\",\"pid\":9,\"tid\":4,\"ts\":1000,\"dur\":250}\n");
    let report = analyze_with_unit(Cursor::new(input), &Limits::default(), 0.001);
    assert_eq!(report.critical_path_us, 0.25);
    assert_eq!(report.critical_path[0].start_us, 1.0);
    assert_eq!(report.critical_path[0].process_name, "worker");
    assert_eq!(report.critical_path[0].thread_name, "cuda:0");
}

#[test]
fn diagnostics_have_a_hard_cap() {
    let report = analyze(
        Cursor::new("bad\nbad\nbad\n"),
        &Limits {
            max_diagnostics: 1,
            ..Limits::default()
        },
    );
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(report.diagnostics_dropped, 2);
}
