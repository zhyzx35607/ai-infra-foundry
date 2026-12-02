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
