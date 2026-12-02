use model_bundle_validator::{
    compare_tensor_inventory, generate, parse_manifest, verify, Diagnostic, Limits, TensorEntry,
};
use std::{fs, os::unix::fs::symlink};
use tempfile::tempdir;

fn limits() -> Limits {
    Limits {
        max_files: 20,
        max_bytes: 1024,
    }
}

#[test]
fn generation_is_stable_and_verification_classifies_inventory_changes() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("weights.bin"), b"weights").unwrap();
    fs::write(dir.path().join("config.json"), b"{}").unwrap();
    let manifest = generate(
        dir.path(),
        vec![TensorEntry {
            name: "layer.weight".into(),
            dtype: "F32".into(),
            shape: vec![2, 3],
            file: "weights.bin".into(),
        }],
        limits(),
    )
    .unwrap();
    assert_eq!(
        manifest,
        generate(dir.path(), manifest.tensors.clone(), limits()).unwrap()
    );
    assert!(verify(dir.path(), &manifest, limits()).unwrap().valid);
    fs::write(dir.path().join("weights.bin"), b"changed").unwrap();
    fs::remove_file(dir.path().join("config.json")).unwrap();
    fs::write(dir.path().join("extra"), b"x").unwrap();
    let result = verify(dir.path(), &manifest, limits()).unwrap();
    let repeated = verify(dir.path(), &manifest, limits()).unwrap();
    assert_eq!(
        serde_json::to_string(&result).unwrap(),
        serde_json::to_string(&repeated).unwrap()
    );
    let actual_hash = generate(dir.path(), vec![], limits()).unwrap();
    assert_ne!(actual_hash.artifact_id, manifest.artifact_id);
    let actual_hash = actual_hash
        .files
        .into_iter()
        .find(|f| f.path == "weights.bin")
        .unwrap()
        .sha256;
    assert_eq!(
        result.diagnostics,
        vec![
            Diagnostic::Missing {
                path: "config.json".into()
            },
            Diagnostic::Unexpected {
                path: "extra".into()
            },
            Diagnostic::Modified {
                path: "weights.bin".into(),
                expected_size: 7,
                actual_size: 7,
                expected_sha256: manifest
                    .files
                    .iter()
                    .find(|f| f.path == "weights.bin")
                    .unwrap()
                    .sha256
                    .clone(),
                actual_sha256: actual_hash,
            },
        ]
    );
}

#[test]
fn rejects_duplicate_entries_and_detects_truncation() {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join("weights"), b"12345678").unwrap();
    let manifest = generate(dir.path(), vec![], limits()).unwrap();
    fs::write(dir.path().join("weights"), b"123").unwrap();
    let result = verify(dir.path(), &manifest, limits()).unwrap();
    assert!(matches!(
        result.diagnostics.as_slice(),
        [Diagnostic::Modified {
            expected_size: 8,
            actual_size: 3,
            ..
        }]
    ));

    let mut duplicate = manifest.clone();
    duplicate.files.push(duplicate.files[0].clone());
    assert!(verify(dir.path(), &duplicate, limits()).is_err());
    let mut duplicate_json = serde_json::to_value(&manifest).unwrap();
    let first_file = duplicate_json["files"][0].clone();
    duplicate_json["files"]
        .as_array_mut()
        .unwrap()
        .push(first_file);
    assert!(parse_manifest(&duplicate_json.to_string()).is_err());
}

#[test]
fn rejects_symlink_and_traversal_manifest() {
    let dir = tempdir().unwrap();
    let outside = tempdir().unwrap();
    fs::write(outside.path().join("secret"), b"secret").unwrap();
    symlink(outside.path().join("secret"), dir.path().join("linked")).unwrap();
    assert!(generate(dir.path(), vec![], limits()).is_err());

    let clean = tempdir().unwrap();
    fs::write(clean.path().join("a"), b"a").unwrap();
    let mut manifest = generate(clean.path(), vec![], limits()).unwrap();
    manifest.files[0].path = "../secret".into();
    // The canonical identity also binds paths; either validation rejects the traversal or stale identity.
    assert!(verify(clean.path(), &manifest, limits()).is_err());
}

#[test]
fn tensor_claims_are_checked_against_extracted_metadata() {
    let claim = TensorEntry {
        name: "embedding.weight".into(),
        dtype: "F16".into(),
        shape: vec![8, 4],
        file: "weights.bin".into(),
    };
    let mut observed = claim.clone();
    observed.shape = vec![8, 5];
    assert_eq!(
        compare_tensor_inventory(&[claim], &[observed]),
        vec![Diagnostic::MetadataInconsistent {
            detail: "tensor embedding.weight metadata differs".into()
        }]
    );
}
