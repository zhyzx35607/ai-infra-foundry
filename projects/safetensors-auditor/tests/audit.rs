use safetensors_auditor::{inspect, inspect_index, inspect_shards, Limits};
use std::io::Cursor;

struct Guarded {
    inner: Cursor<Vec<u8>>,
    forbidden_start: u64,
    reads: Vec<(u64, usize)>,
}

impl std::io::Read for Guarded {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let pos = self.inner.position();
        let n = self.inner.read(buf)?;
        if n > 0 {
            assert!(
                pos + n as u64 <= self.forbidden_start,
                "payload was read during structural audit"
            );
            self.reads.push((pos, n));
        }
        Ok(n)
    }
}

impl std::io::Seek for Guarded {
    fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(pos)
    }
}

fn file(header: &str, payload: &[u8]) -> Vec<u8> {
    let padding = (8 - header.len() % 8) % 8;
    let header_bytes = header.len() + padding;
    let mut bytes = (header_bytes as u64).to_le_bytes().to_vec();
    bytes.extend_from_slice(header.as_bytes());
    bytes.extend(std::iter::repeat_n(b' ', padding));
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
    assert_eq!(report.payload_bytes, 8);
    assert_eq!(report.dtype_totals.get("F32"), Some(&1));
    assert_eq!(report.estimated_payload_bytes, 8);

    let cases = [
        (file("{", &[]), "truncated_json"),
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
    let truncated = file(
        r#"{"w":{"dtype":"F32","shape":[2],"data_offsets":[0,12]}}"#,
        &[0; 8],
    );
    let report = inspect(Cursor::new(truncated), &Limits::default()).unwrap();
    assert_eq!(report.diagnostics[0].code, "out_of_file_range");
    let overlap = file(
        r#"{"a":{"dtype":"U8","shape":[4],"data_offsets":[0,4]},"b":{"dtype":"U8","shape":[2],"data_offsets":[2,4]}}"#,
        &[0; 4],
    );
    let report = inspect(Cursor::new(overlap), &Limits::default()).unwrap();
    assert_eq!(report.diagnostics[0].code, "overlapping_ranges");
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

#[test]
fn rejects_unaligned_header_length_and_skips_checksum_for_truncated_payload() {
    let mut unaligned = 1u64.to_le_bytes().to_vec();
    unaligned.push(b'{');
    assert_eq!(
        inspect(Cursor::new(unaligned), &Limits::default())
            .unwrap_err()
            .0
            .code,
        "invalid_header_alignment"
    );

    let truncated = file(
        r#"{"w":{"dtype":"U8","shape":[4],"data_offsets":[0,4]}}"#,
        &[0, 0],
    );
    let report = inspect(
        Cursor::new(truncated),
        &Limits {
            checksums: true,
            ..Limits::default()
        },
    )
    .unwrap();
    assert_eq!(report.diagnostics[0].code, "out_of_file_range");
    assert_eq!(report.tensors[0].checksum_fnv1a64, None);
}

#[test]
fn checksum_is_streamed_and_structure_only_never_reads_payload() {
    let bytes = file(
        r#"{"w":{"dtype":"U8","shape":[4],"data_offsets":[0,4]}}"#,
        &[1, 2, 3, 4],
    );
    let payload_start = bytes.len() as u64 - 4;
    let guarded = Guarded {
        inner: Cursor::new(bytes.clone()),
        forbidden_start: payload_start,
        reads: vec![],
    };
    let report = inspect(guarded, &Limits::default()).unwrap();
    assert_eq!(report.tensors[0].checksum_fnv1a64, None);

    let report = inspect(
        Cursor::new(bytes),
        &Limits {
            checksums: true,
            checksum_chunk_bytes: 2,
            ..Limits::default()
        },
    )
    .unwrap();
    assert_eq!(
        report.tensors[0].checksum_fnv1a64.as_deref(),
        Some("be7a5e775165785d")
    );
}

#[test]
fn rejects_truncated_json_and_unknown_tensor_fields() {
    let truncated = file(r#"{"w":{"dtype":"U8""#, &[]);
    assert_eq!(
        inspect(Cursor::new(truncated), &Limits::default())
            .unwrap_err()
            .0
            .code,
        "truncated_json"
    );
    let extra = file(
        r#"{"w":{"dtype":"U8","shape":[1],"data_offsets":[0,1],"extra":true}}"#,
        &[0],
    );
    assert_eq!(
        inspect(Cursor::new(extra), &Limits::default())
            .unwrap_err()
            .0
            .code,
        "malformed_tensor"
    );
}

#[test]
fn detects_duplicate_names_in_json_before_map_conversion() {
    let duplicate = file(
        r#"{"w":{"dtype":"U8","shape":[1],"data_offsets":[0,1]},"w":{"dtype":"U8","shape":[1],"data_offsets":[0,1]}}"#,
        &[0],
    );
    assert_eq!(
        inspect(Cursor::new(duplicate), &Limits::default())
            .unwrap_err()
            .0
            .code,
        "duplicate_name"
    );
}

#[test]
fn bounds_dimensions_and_reports_uncovered_payload_with_ranges() {
    let dimensional = file(
        r#"{"w":{"dtype":"U8","shape":[1,1],"data_offsets":[0,1]}}"#,
        &[0],
    );
    let limits = Limits {
        max_dimensions: 1,
        ..Limits::default()
    };
    assert_eq!(
        inspect(Cursor::new(dimensional), &limits)
            .unwrap_err()
            .0
            .code,
        "dimension_count_limit"
    );

    let uncovered = file(
        r#"{"w":{"dtype":"U8","shape":[1],"data_offsets":[1,2]}}"#,
        &[0, 0],
    );
    let report = inspect(Cursor::new(uncovered), &Limits::default()).unwrap();
    assert_eq!(report.diagnostics[0].code, "uncovered_payload");
    assert_eq!(report.diagnostics[0].range, Some((0, 1)));
}

#[test]
fn aggregates_tensor_range_and_size_diagnostics() {
    let bytes = file(
        r#"{"a":{"dtype":"U8","shape":[2],"data_offsets":[0,3]},"b":{"dtype":"U8","shape":[2],"data_offsets":[2,5]}}"#,
        &[0, 0, 0],
    );
    let report = inspect(Cursor::new(bytes), &Limits::default()).unwrap();
    let codes: Vec<_> = report
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code)
        .collect();
    assert!(codes.contains(&"shape_dtype_mismatch"));
    assert!(codes.contains(&"out_of_file_range"));
}

#[test]
fn inventories_shards_in_order_and_reports_duplicate_metadata() {
    let dir = std::env::temp_dir().join(format!("safetensors-auditor-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let a = dir.join("a.safetensors");
    let b = dir.join("b.safetensors");
    std::fs::write(
        &a,
        file(
            r#"{"w":{"dtype":"U8","shape":[1],"data_offsets":[0,1]}}"#,
            &[0],
        ),
    )
    .unwrap();
    std::fs::write(
        &b,
        file(
            r#"{"w":{"dtype":"F16","shape":[1],"data_offsets":[0,2]}}"#,
            &[0, 0],
        ),
    )
    .unwrap();
    let report = inspect_shards([&b, &a], &Limits::default()).unwrap();
    assert!(report.shards[0].path.ends_with("a.safetensors"));
    assert_eq!(report.diagnostics[0].code, "duplicate_shard_tensor");
    assert!(report.diagnostics[0]
        .message
        .contains("inconsistent metadata"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn validates_index_ownership_and_missing_shards() {
    let dir = std::env::temp_dir().join(format!("safetensors-index-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let shard = dir.join("model-1.safetensors");
    let index = dir.join("model.safetensors.index.json");
    std::fs::write(
        &shard,
        file(
            r#"{"w":{"dtype":"U8","shape":[1],"data_offsets":[0,1]}}"#,
            &[0],
        ),
    )
    .unwrap();
    std::fs::write(
        &index,
        r#"{"metadata":{"total_size":1},"weight_map":{"w":"missing.safetensors","absent":"model-1.safetensors"}}"#,
    )
    .unwrap();
    let report = inspect_index(&index, [&shard], &Limits::default()).unwrap();
    let codes: Vec<_> = report.diagnostics.iter().map(|d| d.code).collect();
    assert!(codes.contains(&"missing_shard"));
    assert!(codes.contains(&"missing_index_tensor"));
    std::fs::remove_dir_all(dir).unwrap();
}
