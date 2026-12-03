use safetensors_integrity_auditor::{inspect, Limits};

const VALID: &[u8] = include_bytes!("../fixtures/valid.safetensors");
const MALFORMED: &[u8] = include_bytes!("../fixtures/malformed.safetensors");
const TRUNCATED: &[u8] = include_bytes!("../fixtures/truncated-header.safetensors");
const OVERFLOW: &[u8] = include_bytes!("../fixtures/overflow.safetensors");
const OVERLAP: &[u8] = include_bytes!("../fixtures/overlap.safetensors");
const EXCESSIVE: &[u8] = include_bytes!("../fixtures/excessive-header.safetensors");

#[test]
fn fixture_corpus_reports_precise_integrity_classes_and_is_deterministic() {
    let valid = inspect(VALID, Some("valid.safetensors"), Limits::default());
    assert!(valid.valid);
    assert_eq!(valid.tensors.len(), 1);
    assert_eq!(valid.tensors[0].name, "weight");
    assert_eq!(valid.tensors[0].expected_bytes, Some(8));
    assert_eq!((valid.tensors[0].start, valid.tensors[0].end), (0, 8));

    let malformed = inspect(MALFORMED, Some("malformed.safetensors"), Limits::default());
    assert_eq!(malformed.diagnostics[0].code, "invalid_json");
    assert_eq!(
        malformed.diagnostics[0].file.as_deref(),
        Some("malformed.safetensors")
    );

    let truncated = inspect(
        TRUNCATED,
        Some("truncated-header.safetensors"),
        Limits::default(),
    );
    assert_eq!(truncated.diagnostics[0].code, "truncated_header");

    let overflow = inspect(OVERFLOW, Some("overflow.safetensors"), Limits::default());
    assert!(overflow
        .diagnostics
        .iter()
        .any(|finding| finding.code == "shape_overflow" && finding.tensor.as_deref() == Some("x")));

    let overlap_a = inspect(OVERLAP, Some("overlap.safetensors"), Limits::default());
    let overlap_b = inspect(OVERLAP, Some("overlap.safetensors"), Limits::default());
    assert!(overlap_a
        .diagnostics
        .iter()
        .any(|finding| finding.code == "overlap" && finding.tensor.as_deref() == Some("b")));
    assert_eq!(
        serde_json::to_vec(&overlap_a).unwrap(),
        serde_json::to_vec(&overlap_b).unwrap(),
        "the same input must produce byte-for-byte stable JSON"
    );
}

#[test]
fn header_limit_rejects_before_parsing_the_declared_header() {
    let report = inspect(
        EXCESSIVE,
        Some("excessive-header.safetensors"),
        Limits {
            max_header_bytes: 16,
            ..Limits::default()
        },
    );

    assert!(!report.valid);
    assert!(report.tensors.is_empty());
    assert_eq!(report.header_size, Some(284));
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(report.diagnostics[0].code, "header_too_large");
    assert_eq!(report.diagnostics[0].byte_offset, Some(0));
}
