use reproducible_sbom_resolver::{resolve_path, serialize};
use std::path::Path;

#[test]
fn cargo_graph_captures_direct_transitive_unresolved_and_cycles() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    let graph = resolve_path(&root.join("Cargo.lock"), Some(&root.join("Cargo.toml"))).unwrap();
    assert!(graph
        .edges
        .iter()
        .any(|e| e.classification == "direct" && e.to == "pkg:alpha@1.2.0"));
    assert!(graph.edges.iter().any(|e| e.classification == "transitive"
        && e.from == "pkg:alpha@1.2.0"
        && e.to == "pkg:beta@2.0.0"));
    let direct = graph
        .edges
        .iter()
        .find(|e| e.classification == "direct")
        .unwrap();
    assert_eq!(direct.constraint.as_deref(), Some("^1.0"));
    assert!(direct.provenance.contains("Cargo.toml:dependencies.alpha"));
    assert!(graph
        .diagnostics
        .iter()
        .any(|d| d.code == "unresolved_dependency"));
    assert_eq!(
        serialize(&graph, "cyclonedx").unwrap(),
        serialize(&graph, "cyclonedx").unwrap()
    );
}

#[test]
fn cycles_and_conflicting_locked_versions_are_explicit() {
    let dir = tempfile::tempdir().unwrap();
    let lock = dir.path().join("Cargo.lock");
    let manifest = dir.path().join("Cargo.toml");
    std::fs::write(
        &manifest,
        "[package]\nname='app'\nversion='1.0.0'\n[dependencies]\nalpha='*'\n",
    )
    .unwrap();
    std::fs::write(&lock, "[[package]]\nname='app'\nversion='1.0.0'\ndependencies=['alpha 1.0.0', 'alpha 2.0.0']\n\n[[package]]\nname='alpha'\nversion='1.0.0'\ndependencies=['beta 1.0.0']\n\n[[package]]\nname='alpha'\nversion='2.0.0'\ndependencies=['beta 1.0.0']\n\n[[package]]\nname='beta'\nversion='1.0.0'\ndependencies=['alpha 1.0.0']\n").unwrap();
    let graph = resolve_path(&lock, Some(&manifest)).unwrap();
    assert!(graph
        .cycles
        .iter()
        .any(|cycle| cycle.contains(&"pkg:alpha@1.0.0".to_owned())));
    assert!(graph
        .diagnostics
        .iter()
        .any(|d| d.code == "dependency_cycle"));
    assert!(graph
        .diagnostics
        .iter()
        .any(|d| d.code == "conflicting_dependency_versions"));
    let edge = graph
        .edges
        .iter()
        .find(|e| e.from == "pkg:alpha@1.0.0" && e.to == "pkg:beta@1.0.0")
        .unwrap();
    assert!(edge
        .provenance
        .contains("Cargo.lock:package.alpha@1.0.0.dependencies"));
}
#[test]
fn npm_lock_is_parsed_and_malformed_lock_rejected() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
    let graph = resolve_path(
        &root.join("package-lock.json"),
        Some(&root.join("package.json")),
    )
    .unwrap();
    assert!(graph.edges.iter().any(|e| e.to == "pkg:alpha@1.2.0"));
    let bad = tempfile::NamedTempFile::new().unwrap();
    std::fs::write(bad.path(), "not a lockfile").unwrap();
    assert!(resolve_path(bad.path(), None).is_err());
}
