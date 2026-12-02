use s3_multipart_auditor::{audit, parse, synthetic, Limits};

#[test]
fn synthetic_states_exercise_core_consistency_rules() {
    let valid = audit(&synthetic("valid").unwrap());
    assert!(valid.valid);
    assert!(valid.diagnostics.is_empty());

    let incomplete = audit(&synthetic("incomplete").unwrap());
    assert!(!incomplete.valid);
    assert!(incomplete
        .diagnostics
        .iter()
        .any(|d| d.code == "missing_parts"));
    assert!(incomplete
        .diagnostics
        .iter()
        .any(|d| d.code == "declared_count_mismatch"));

    let duplicate = audit(&synthetic("duplicated").unwrap());
    assert!(duplicate
        .diagnostics
        .iter()
        .any(|d| d.code == "duplicate_part_number"));
    assert!(duplicate
        .diagnostics
        .iter()
        .any(|d| d.code == "duplicate_identity"));

    let oversized = audit(&synthetic("oversized").unwrap());
    assert!(oversized
        .diagnostics
        .iter()
        .any(|d| d.code == "part_size_out_of_bounds"));

    let mismatch = audit(&synthetic("inconsistent-total").unwrap());
    assert!(mismatch
        .diagnostics
        .iter()
        .any(|d| d.code == "declared_total_mismatch"));
}

#[test]
fn bounded_parse_and_diagnostic_order_are_stable() {
    let manifest = synthetic("reordered").unwrap();
    let bytes = serde_json::to_vec(&manifest).unwrap();
    let limits = Limits {
        max_input_bytes: bytes.len() - 1,
        ..Limits::default()
    };
    assert!(parse(&bytes, &limits).unwrap_err().contains("byte limit"));
    let limits = Limits {
        max_parts: 2,
        ..Limits::default()
    };
    assert!(parse(&bytes, &limits).unwrap_err().contains("part count"));

    let first = audit(&manifest);
    let second = audit(&manifest);
    let codes = first.diagnostics.iter().map(|d| d.code).collect::<Vec<_>>();
    assert_eq!(
        first.diagnostics.iter().map(|d| d.code).collect::<Vec<_>>(),
        second
            .diagnostics
            .iter()
            .map(|d| d.code)
            .collect::<Vec<_>>()
    );
    assert!(codes.contains(&"parts_reordered"));
}
