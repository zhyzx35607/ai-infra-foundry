use model_dependency_lock::{canonical, resolve, verify, Artifact, Manifest, Registry};
use std::{fs, path::PathBuf};
fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("fixtures")
        .join(name)
}
fn load<T: serde::de::DeserializeOwned>(name: &str) -> T {
    serde_json::from_slice(&fs::read(fixture(name)).unwrap()).unwrap()
}
#[test]
fn resolution_is_order_independent_and_verification_checks_digest() {
    let m: Manifest = load("manifest.json");
    let a: Registry = load("registry-a.json");
    let b: Registry = load("registry-b.json");
    let one = resolve(&m, &[a.clone(), b.clone()]).unwrap();
    let two = resolve(&m, &[b.clone(), a.clone()]).unwrap();
    let bytes = canonical(&one).unwrap();
    assert_eq!(bytes, canonical(&two).unwrap());
    let p = std::env::temp_dir().join(format!("model-lock-{}.json", std::process::id()));
    fs::write(&p, &bytes).unwrap();
    verify(&p, &[a.clone(), b.clone()]).unwrap();
    let mut changed = b;
    changed
        .artifacts
        .iter_mut()
        .find(|x| x.identity == "acme/adapter")
        .unwrap()
        .digest = "sha256:changed".into();
    assert!(verify(&p, &[a, changed]).is_err());
    let _ = fs::remove_file(p);
}
#[test]
fn reports_conflicting_constraint_and_duplicate_lock_identity() {
    let mut m: Manifest = load("manifest.json");
    m.artifacts[0].version = ">=9.0.0".into();
    let e = resolve(&m, &[load("registry-a.json"), load("registry-b.json")])
        .unwrap_err()
        .to_string();
    assert!(e.contains("conflict for acme/tokenizer"));
    let mut lock = model_dependency_lock::Lockfile {
        schema_version: 1,
        artifacts: vec![
            Artifact {
                identity: "x".into(),
                kind: "weights".into(),
                version: "1.0.0".into(),
                digest: "sha256:x".into(),
            },
            Artifact {
                identity: "x".into(),
                kind: "weights".into(),
                version: "1.0.0".into(),
                digest: "sha256:x".into(),
            },
        ],
    };
    let p = std::env::temp_dir().join(format!("model-lock-dup-{}.json", std::process::id()));
    fs::write(&p, canonical(&lock).unwrap()).unwrap();
    let r: Registry =
        serde_json::from_value(serde_json::json!({"schema_version":1,"artifacts":[]})).unwrap();
    assert!(verify(&p, &[r])
        .unwrap_err()
        .to_string()
        .contains("duplicate identity"));
    lock.artifacts.clear();
    let _ = fs::remove_file(p);
}
