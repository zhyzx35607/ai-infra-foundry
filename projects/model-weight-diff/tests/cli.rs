use model_weight_diff::{CompareOptions, compare, inventory, write_fixture};

#[test]
fn fixture_comparison_finds_structure_and_numeric_changes_under_byte_limit() {
    let root = std::env::temp_dir().join(format!("model-weight-diff-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let before_path = root.join("before.safetensors");
    let after_path = root.join("after.safetensors");
    write_fixture(&before_path, 0).unwrap();
    write_fixture(&after_path, 1).unwrap();
    let report = compare(
        &inventory(before_path).unwrap(),
        &inventory(after_path).unwrap(),
        CompareOptions {
            sample_elements: None,
            byte_limit: 1024,
            absolute_tolerance: 0.0,
            relative_tolerance: 0.0,
        },
    )
    .unwrap();
    assert!(report.missing.is_empty());
    assert_eq!(report.added, vec!["added"]);
    assert_eq!(report.renamed_candidates.len(), 1);
    assert_eq!(
        report.renamed_candidates[0].before_name.as_deref(),
        Some("removed")
    );
    assert_eq!(report.changed.len(), 1);
    assert_eq!(report.changed[0].name, "layer.weight");
    assert!(report.bytes_read <= report.byte_limit);
    std::fs::remove_dir_all(root).unwrap();
}
