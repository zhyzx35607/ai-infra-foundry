use dataset_lineage::{diff, snapshot, verify, SymlinkMode};

#[test]
fn snapshot_diff_and_verify_track_real_tree_changes() {
    let base = std::env::temp_dir().join(format!("lineage-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(base.join("stable.txt"), b"same").unwrap();
    std::fs::write(base.join("change.txt"), b"old").unwrap();
    std::fs::write(base.join("remove.txt"), b"gone").unwrap();
    let old = snapshot(&base, &[], SymlinkMode::Skip).unwrap();
    std::fs::write(base.join("change.txt"), b"new bytes").unwrap();
    std::fs::remove_file(base.join("remove.txt")).unwrap();
    std::fs::write(base.join("add.txt"), b"added").unwrap();
    let new = snapshot(&base, &[], SymlinkMode::Skip).unwrap();
    let changes = diff(&old, &new);
    assert_eq!(
        changes
            .iter()
            .map(|c| (c.path.as_str(), c.kind.as_str()))
            .collect::<Vec<_>>(),
        vec![
            ("add.txt", "added"),
            ("change.txt", "content_changed"),
            ("remove.txt", "removed")
        ]
    );
    assert_ne!(old.root, new.root);
    let result = verify(&base, &new, &[], SymlinkMode::Skip).unwrap();
    assert!(result.valid && result.root_matches);
    std::fs::write(base.join("unexpected.txt"), b"drift").unwrap();
    let result = verify(&base, &new, &[], SymlinkMode::Skip).unwrap();
    assert!(!result.valid && result.unexpected == vec!["unexpected.txt"]);
    std::fs::remove_dir_all(base).unwrap();
}
