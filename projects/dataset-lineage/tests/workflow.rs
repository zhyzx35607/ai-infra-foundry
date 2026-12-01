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

#[test]
fn content_root_is_stable_across_metadata_and_ignore_rules_are_applied() {
    let base = std::env::temp_dir().join(format!("lineage-stability-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("cache")).unwrap();
    std::fs::write(base.join("data.bin"), b"payload").unwrap();
    std::fs::write(base.join("cache/tmp"), b"ignored").unwrap();
    let rules = vec!["cache/".to_owned(), "*.log".to_owned()];
    let before = snapshot(&base, &rules, SymlinkMode::Skip).unwrap();
    std::fs::write(base.join("cache/tmp"), b"changed ignored content").unwrap();
    let after = snapshot(&base, &rules, SymlinkMode::Skip).unwrap();
    assert_eq!(before.root, after.root);
    assert!(diff(&before, &after).is_empty());
    assert_eq!(
        before
            .entries
            .iter()
            .map(|entry| entry.path.as_str())
            .collect::<Vec<_>>(),
        vec!["data.bin"]
    );
    std::fs::remove_dir_all(base).unwrap();
}

#[cfg(unix)]
#[test]
fn symlink_record_and_follow_modes_preserve_manifest_paths() {
    use std::os::unix::fs::symlink;
    let base = std::env::temp_dir().join(format!("lineage-links-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(base.join("nested")).unwrap();
    std::fs::write(base.join("nested/data"), b"linked").unwrap();
    symlink("nested/data", base.join("file-link")).unwrap();
    symlink("nested", base.join("dir-link")).unwrap();
    let recorded = snapshot(&base, &[], SymlinkMode::Record).unwrap();
    assert_eq!(
        recorded
            .entries
            .iter()
            .filter(|entry| entry.kind == "symlink")
            .count(),
        2
    );
    let followed = snapshot(&base, &[], SymlinkMode::Follow).unwrap();
    assert!(followed
        .entries
        .iter()
        .any(|entry| entry.path == "dir-link/data" && entry.kind == "file"));
    assert!(followed
        .entries
        .iter()
        .any(|entry| entry.path == "file-link" && entry.kind == "file"));
    assert_eq!(followed.entries.len(), 3);
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn verify_classifies_missing_modified_and_unexpected_paths() {
    let base = std::env::temp_dir().join(format!("lineage-verify-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&base).unwrap();
    std::fs::write(base.join("change"), b"old").unwrap();
    std::fs::write(base.join("missing"), b"gone").unwrap();
    let expected = snapshot(&base, &[], SymlinkMode::Skip).unwrap();
    std::fs::write(base.join("change"), b"new").unwrap();
    std::fs::remove_file(base.join("missing")).unwrap();
    std::fs::write(base.join("extra"), b"new file").unwrap();
    let result = verify(&base, &expected, &[], SymlinkMode::Skip).unwrap();
    assert_eq!(result.missing, vec!["missing"]);
    assert_eq!(result.modified, vec!["change"]);
    assert_eq!(result.unexpected, vec!["extra"]);
    assert!(!result.valid && !result.root_matches);
    std::fs::remove_dir_all(base).unwrap();
}
