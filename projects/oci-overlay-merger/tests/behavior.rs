use oci_overlay_merger::{apply_layers, parse_jsonl, EntryType};
use std::process::Command;

fn fixture() -> Vec<u8> { include_bytes!("fixtures/layers.jsonl").to_vec() }

#[test]
fn applies_deletion_opaque_directory_and_type_replacement_deterministically() {
    let entries = parse_jsonl(&fixture()).unwrap();
    let first = apply_layers(&entries);
    let second = apply_layers(&entries);
    assert_eq!(first, second);
    let paths: Vec<_> = first.entries.iter().map(|e| e.path.as_str()).collect();
    assert!(paths.contains(&"etc"));
    assert!(!paths.contains(&"etc/old.conf"));
    assert!(paths.contains(&"cache/new"));
    assert!(!paths.contains(&"cache/one"));
    assert!(!paths.contains(&"cache/two"));
    assert_eq!(first.entries.iter().find(|e| e.path == "switch").unwrap().kind, EntryType::File);
    assert!(!paths.contains(&"switch/child"));
    assert!(first.diagnostics.iter().any(|d| d.code == "path_type_replacement"));
}

#[test]
fn malformed_paths_and_invalid_links_are_rejected_or_reported() {
    assert!(parse_jsonl(br#"{"layer":0,"path":"../../escape","type":"file"}"#).is_err());
    let entries = parse_jsonl(br#"{"layer":0,"path":"missing-link","type":"hardlink","target":"absent"}"#).unwrap();
    assert!(apply_layers(&entries).diagnostics.iter().any(|d| d.code == "invalid_hardlink"));
}

#[test]
fn cli_output_is_stable_across_runs() {
    let bin = env!("CARGO_BIN_EXE_oci-overlay-merger");
    let manifest = format!("{}/tests/fixtures/layers.jsonl", env!("CARGO_MANIFEST_DIR"));
    let a = Command::new(bin).arg(&manifest).output().unwrap();
    let b = Command::new(bin).arg(&manifest).output().unwrap();
    assert!(a.status.success());
    assert_eq!(a.stdout, b.stdout);
}
