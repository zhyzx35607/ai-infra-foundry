use safetensors_auditor::{inspect, Limits};
use std::io::Cursor;

fn file(header: &str, payload: &[u8]) -> Vec<u8> {
    let mut bytes = (header.len() as u64).to_le_bytes().to_vec();
    bytes.extend_from_slice(header.as_bytes());
    bytes.extend_from_slice(payload);
    bytes
}

#[test]
fn accepts_valid_tensor_and_rejects_corruption_classes() {
    let good = file(
        r#"{"w":{"dtype":"F32","shape":[2],"data_offsets":[0,8]}}"#,
        &[0; 8],
    );
    let report = inspect(Cursor::new(good), &Limits::default()).unwrap();
    assert_eq!(report.tensors[0].byte_length, 8);

    let cases = [
        (file("{", &[]), "malformed_header"),
        (
            file(
                r#"{"w":{"dtype":"F32","shape":[2],"data_offsets":[0,12]}}"#,
                &[0; 8],
            ),
            "out_of_file_range",
        ),
        (
            file(
                r#"{"a":{"dtype":"U8","shape":[4],"data_offsets":[0,4]},"b":{"dtype":"U8","shape":[2],"data_offsets":[2,4]}}"#,
                &[0; 4],
            ),
            "overlapping_ranges",
        ),
        (
            file(
                r#"{"w":{"dtype":"UNKNOWN","shape":[1],"data_offsets":[0,1]}}"#,
                &[0],
            ),
            "unsupported_dtype",
        ),
    ];
    for (bytes, code) in cases {
        assert_eq!(
            inspect(Cursor::new(bytes), &Limits::default())
                .unwrap_err()
                .0
                .code,
            code
        );
    }
}

#[test]
fn enforces_header_limit_before_allocation() {
    let bytes = 1000u64.to_le_bytes().to_vec();
    let limits = Limits {
        max_header_bytes: 32,
        ..Limits::default()
    };
    assert_eq!(
        inspect(Cursor::new(bytes), &limits).unwrap_err().0.code,
        "header_limit"
    );
}
