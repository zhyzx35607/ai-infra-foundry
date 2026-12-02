use wasm_fuel_budget_estimator::analyze;

fn fixture(name: &str) -> Vec<u8> {
    std::fs::read(format!(
        "{}/fixtures/{name}.wasm",
        env!("CARGO_MANIFEST_DIR")
    ))
    .unwrap()
}

#[test]
fn reports_straight_line_fuel_and_declared_memory() {
    let report = analyze(&fixture("straight-line")).unwrap();
    assert_eq!(report.instruction_count, 2);
    assert_eq!(report.fuel_upper_bound(), Some(2));
    assert_eq!(report.memory_min_pages, 2);
    assert_eq!(report.memory_max_pages, Some(4));
    assert_eq!(report.memory_peak_bytes(), Some(131_072));
}

#[test]
fn reports_unbounded_loop_and_growth_explicitly() {
    let loop_report = analyze(&fixture("loop")).unwrap();
    assert_eq!(loop_report.fuel_upper_bound(), None);
    assert!(loop_report.diagnostics.iter().any(|d| d.contains("loop")));
    let grow_report = analyze(&fixture("memory-grow")).unwrap();
    assert_eq!(grow_report.memory_peak_bytes(), None);
}

#[test]
fn rejects_malformed_and_unsupported_bodies() {
    assert!(analyze(&fixture("malformed")).is_err());
    assert!(analyze(&fixture("unsupported-opcode"))
        .unwrap_err()
        .contains("unsupported opcode"));
}

#[test]
fn report_is_valid_json_with_nullable_bounds() {
    let json = analyze(&fixture("loop")).unwrap().to_json();
    assert!(json.starts_with("{\"functions\":[{"));
    assert!(json.contains("\"fuel_upper_bound\":null"));
    assert!(json.contains("\"contains_loop\":true"));
}
