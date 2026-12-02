use safetensors_integrity_auditor::{inspect, inspect_shard_index, Limits};
use std::collections::{BTreeMap, BTreeSet};

fn file(header: &str, payload: &[u8]) -> Vec<u8> {
    let mut result = (header.len() as u64).to_le_bytes().to_vec();
    result.extend_from_slice(header.as_bytes());
    result.extend_from_slice(payload);
    result
}

#[test]
fn validates_full_coverage_and_rejects_overlaps_and_oversized_header() {
    let good = file(
        r#"{"weight":{"dtype":"F32","shape":[2],"data_offsets":[0,8]}}"#,
        &[0; 8],
    );
    assert!(inspect(&good, None, Limits::default()).valid);
    let bad = file(
        r#"{"a":{"dtype":"U8","shape":[2],"data_offsets":[0,2]},"b":{"dtype":"U8","shape":[2],"data_offsets":[1,3]}}"#,
        &[0; 3],
    );
    let report = inspect(&bad, Some("fixture.safetensors"), Limits::default());
    assert!(report
        .diagnostics
        .iter()
        .any(|item| item.code == "overlap" && item.file.as_deref() == Some("fixture.safetensors")));
    let rejected = inspect(
        &good,
        None,
        Limits {
            max_header_bytes: 8,
            ..Limits::default()
        },
    );
    assert_eq!(rejected.diagnostics[0].code, "header_too_large");
    let duplicate = file(
        r#"{"same":{"dtype":"U8","shape":[1],"data_offsets":[0,1]},"same":{"dtype":"U8","shape":[1],"data_offsets":[1,2]}}"#,
        &[0; 2],
    );
    assert!(inspect(&duplicate, None, Limits::default())
        .diagnostics
        .iter()
        .any(|item| item.code == "duplicate_tensor_name"));
}

#[test]
fn checks_shard_index_bidirectionally() {
    let index = br#"{"weight_map":{"a":"one.safetensors","b":"missing.safetensors"}}"#;
    let shards = BTreeMap::from([(
        "one.safetensors".to_owned(),
        BTreeSet::from(["a".to_owned(), "extra".to_owned()]),
    )]);
    let report = inspect_shard_index(index, &shards);
    assert!(!report.valid);
    assert_eq!(
        report
            .diagnostics
            .iter()
            .filter(|item| item.code == "missing_shard")
            .count(),
        1
    );
    assert!(report
        .diagnostics
        .iter()
        .any(|item| item.code == "unindexed_shard_tensor"));
}

#[test]
fn rejects_truncation_overflow_metadata_and_tensor_limits() {
    let truncated = 20u64
        .to_le_bytes()
        .into_iter()
        .chain(b"{}".iter().copied())
        .collect::<Vec<_>>();
    assert_eq!(
        inspect(&truncated, None, Limits::default()).diagnostics[0].code,
        "truncated_header"
    );

    let overflow = file(
        r#"{"x":{"dtype":"F64","shape":[18446744073709551615,2],"data_offsets":[0,0]}}"#,
        &[],
    );
    assert!(inspect(&overflow, None, Limits::default())
        .diagnostics
        .iter()
        .any(|d| d.code == "shape_overflow"));

    let metadata = file(r#"{"__metadata__":{"note":"long"}}"#, &[]);
    let report = inspect(
        &metadata,
        None,
        Limits {
            max_metadata_bytes: 2,
            ..Limits::default()
        },
    );
    assert!(report
        .diagnostics
        .iter()
        .any(|d| d.code == "metadata_too_large"));

    let two = file(
        r#"{"a":{"dtype":"U8","shape":[0],"data_offsets":[0,0]},"b":{"dtype":"U8","shape":[0],"data_offsets":[0,0]}}"#,
        &[],
    );
    let limited = inspect(
        &two,
        None,
        Limits {
            max_tensors: 1,
            ..Limits::default()
        },
    );
    assert!(limited.diagnostics.iter().any(|d| d.code == "tensor_limit"));
}
