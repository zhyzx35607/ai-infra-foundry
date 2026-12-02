use safetensors_layout_auditor::{audit, Limits};
use std::io::Cursor;

fn file(header: &str, payload: &[u8]) -> Vec<u8> {
    let mut bytes = (header.len() as u64).to_le_bytes().to_vec();
    bytes.extend_from_slice(header.as_bytes());
    bytes.extend_from_slice(payload);
    bytes
}

#[test]
fn accepts_valid_and_reports_layout_findings() {
    let bytes = file(
        r#"{"a":{"dtype":"U8","shape":[2],"data_offsets":[0,2]},"b":{"dtype":"F32","shape":[1],"data_offsets":[2,6]}}"#,
        &[0; 6],
    );
    let report = audit(Cursor::new(bytes), Limits::default()).unwrap();
    assert!(report.valid);
    assert_eq!(report.tensors, 2);
    let bytes = file(
        r#"{"a":{"dtype":"U8","shape":[2],"data_offsets":[0,3]},"b":{"dtype":"U8","shape":[1],"data_offsets":[2,3]}}"#,
        &[0; 4],
    );
    let report = audit(
        Cursor::new(bytes),
        Limits {
            max_dimension: u64::MAX,
            ..Limits::default()
        },
    )
    .unwrap();
    assert!(report
        .diagnostics
        .iter()
        .any(|d| d.code == "BYTE_LENGTH_MISMATCH"));
    assert!(report
        .diagnostics
        .iter()
        .any(|d| d.code == "OVERLAPPING_OFFSETS"));
    assert!(report
        .diagnostics
        .iter()
        .any(|d| d.code == "TRAILING_PAYLOAD"));
}

#[test]
fn rejects_truncation_and_duplicate_keys() {
    assert!(audit(Cursor::new([1, 2]), Limits::default()).is_err());
    let bytes = file(
        r#"{"x":{"dtype":"U8","shape":[1],"data_offsets":[0,1]},"x":{"dtype":"U8","shape":[1],"data_offsets":[1,2]}}"#,
        &[0, 0],
    );
    let report = audit(Cursor::new(bytes), Limits::default()).unwrap();
    assert!(report
        .diagnostics
        .iter()
        .any(|d| d.code == "DUPLICATE_NAME"));
}

#[test]
fn enforces_header_limit_and_shape_arithmetic() {
    let bytes = file("{}", &[]);
    assert!(audit(
        Cursor::new(bytes),
        Limits {
            max_header_bytes: 1,
            ..Limits::default()
        }
    )
    .is_err());
    let bytes = file(
        r#"{"huge":{"dtype":"U64","shape":[18446744073709551615,2],"data_offsets":[0,0]}}"#,
        &[],
    );
    let error = audit(
        Cursor::new(bytes),
        Limits {
            max_dimension: u64::MAX,
            ..Limits::default()
        },
    )
    .unwrap_err();
    assert!(error.to_string().contains("SHAPE_OVERFLOW"));
}
