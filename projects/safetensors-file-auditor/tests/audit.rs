use safetensors_file_auditor::{audit, Limits};
use std::io::Cursor;

fn file(header: &str, data: &[u8]) -> Cursor<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&(header.len() as u64).to_le_bytes());
    bytes.extend_from_slice(header.as_bytes());
    bytes.extend_from_slice(data);
    Cursor::new(bytes)
}

#[test]
fn validates_coverage_and_hashes_data_region() {
    let mut input = file(
        r#"{"w":{"dtype":"F32","shape":[2],"data_offsets":[0,8]}}"#,
        b"12345678",
    );
    let report = audit(&mut input, &Limits::default(), true).unwrap();
    assert!(report.findings.is_empty());
    assert_eq!(report.tensors[0].expected_bytes, Some(8));
    assert_eq!(
        report.data_sha256.as_deref(),
        Some("ef797c8118f02dfb649607dd5d3f8c7623048c9c063d532cc95c5ed7a898a64f")
    );
}

#[test]
fn bounds_parsing_and_reports_overflow_overlap_and_gap() {
    let mut limited = file("{}", b"");
    let limits = Limits {
        max_header_size: 1,
        ..Limits::default()
    };
    assert_eq!(
        audit(&mut limited, &limits, false).unwrap().findings[0].code,
        "header_too_large"
    );

    let mut input = file(
        r#"{"a":{"dtype":"U64","shape":[18446744073709551615,2],"data_offsets":[0,8]},"b":{"dtype":"U8","shape":[1],"data_offsets":[4,5]}}"#,
        b"0123456789",
    );
    let report = audit(&mut input, &Limits::default(), false).unwrap();
    let codes: Vec<_> = report.findings.iter().map(|f| f.code.as_str()).collect();
    assert!(codes.contains(&"size_overflow"));
    assert!(codes.contains(&"overlap"));
    assert!(codes.contains(&"trailing_bytes"));
}

#[test]
fn detects_repeated_top_level_names_before_json_map_collapse() {
    let mut input = file(r#"{"w":{},"w":{}}"#, b"");
    let report = audit(&mut input, &Limits::default(), false).unwrap();
    assert!(report
        .findings
        .iter()
        .any(|finding| finding.code == "duplicate_name" && finding.tensor.as_deref() == Some("w")));
}
