use gguf_inspector::{inspect, inspect_with_limits, Limits};
use std::io::Cursor;
fn u32w(v: &mut Vec<u8>, x: u32) {
    v.extend(x.to_le_bytes())
}
fn u64w(v: &mut Vec<u8>, x: u64) {
    v.extend(x.to_le_bytes())
}
fn s(v: &mut Vec<u8>, x: &str) {
    u64w(v, x.len() as u64);
    v.extend(x.as_bytes())
}
fn fixture(offset: u64) -> Vec<u8> {
    let mut v = b"GGUF".to_vec();
    u32w(&mut v, 3);
    u64w(&mut v, 1);
    u64w(&mut v, 1);
    s(&mut v, "meta");
    u32w(&mut v, 7);
    v.push(1);
    s(&mut v, "x");
    u32w(&mut v, 1);
    u64w(&mut v, 64);
    u32w(&mut v, 2);
    u64w(&mut v, offset);
    let n = (32 - v.len() % 32) % 32;
    v.resize(v.len() + n, 0);
    v.resize(v.len() + 128, 0);
    v
}

fn empty_fixture(version: u32) -> Vec<u8> {
    let mut v = b"GGUF".to_vec();
    u32w(&mut v, version);
    u64w(&mut v, 0);
    u64w(&mut v, 0);
    v
}

#[test]
fn accepts_supported_versions_and_rejects_others() {
    for version in [2, 3] {
        assert_eq!(
            inspect(Cursor::new(empty_fixture(version)))
                .unwrap()
                .version,
            version
        );
    }
    for version in [0, 1, 4] {
        assert!(inspect(Cursor::new(empty_fixture(version)))
            .unwrap_err()
            .to_string()
            .contains("unsupported GGUF version"));
    }
}
#[test]
fn parses_tensor_layout_and_metadata() {
    let r = inspect(Cursor::new(fixture(0))).unwrap();
    assert_eq!(r.tensors[0].storage_bytes, 36);
    assert_eq!(r.total_storage_bytes, 36);
    assert_eq!(r.metadata[0].value, true);
}
#[test]
fn rejects_bad_range_and_truncated_metadata() {
    assert!(inspect(Cursor::new(fixture(128)))
        .unwrap_err()
        .to_string()
        .contains("exceeds file size"));
    let mut v = fixture(0);
    v.truncate(19);
    assert!(inspect(Cursor::new(v))
        .unwrap_err()
        .to_string()
        .contains("truncated file"));
}

#[test]
fn rejects_duplicate_keys_and_invalid_metadata_values() {
    let mut duplicate = b"GGUF".to_vec();
    u32w(&mut duplicate, 3);
    u64w(&mut duplicate, 0);
    u64w(&mut duplicate, 2);
    for _ in 0..2 {
        s(&mut duplicate, "same");
        u32w(&mut duplicate, 7);
        duplicate.push(1);
    }
    assert!(inspect(Cursor::new(duplicate))
        .unwrap_err()
        .to_string()
        .contains("duplicate metadata key"));

    let mut invalid_bool = b"GGUF".to_vec();
    u32w(&mut invalid_bool, 3);
    u64w(&mut invalid_bool, 0);
    u64w(&mut invalid_bool, 1);
    s(&mut invalid_bool, "flag");
    u32w(&mut invalid_bool, 7);
    invalid_bool.push(2);
    assert!(inspect(Cursor::new(invalid_bool))
        .unwrap_err()
        .to_string()
        .contains("boolean metadata must be 0 or 1"));
}

#[test]
fn rejects_misaligned_and_overlapping_tensor_ranges() {
    assert!(inspect(Cursor::new(fixture(1)))
        .unwrap_err()
        .to_string()
        .contains("is not aligned"));

    let mut v = b"GGUF".to_vec();
    u32w(&mut v, 3);
    u64w(&mut v, 2);
    u64w(&mut v, 0);
    for name in ["a", "b"] {
        s(&mut v, name);
        u32w(&mut v, 1);
        u64w(&mut v, 64);
        u32w(&mut v, 2);
        u64w(&mut v, 0);
    }
    v.resize(160, 0);
    assert!(inspect(Cursor::new(v))
        .unwrap_err()
        .to_string()
        .contains("ranges overlap"));
}

#[test]
fn cli_outputs_stable_json_and_table_summaries() {
    use std::fs::remove_file;
    use std::process::Command;

    let path = std::env::temp_dir().join(format!("gguf-cli-{}.gguf", std::process::id()));
    std::fs::write(&path, fixture(0)).unwrap();
    let json = Command::new(env!("CARGO_BIN_EXE_gguf-inspector"))
        .arg("inspect")
        .arg(&path)
        .arg("--json")
        .output()
        .unwrap();
    assert!(json.status.success());
    let value: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(value["version"], 3);
    assert_eq!(value["alignment"], 32);
    assert_eq!(value["metadata"][0]["key"], "meta");
    assert_eq!(value["tensors"][0]["name"], "x");
    assert_eq!(value["total_storage_bytes"], 36);

    let table = Command::new(env!("CARGO_BIN_EXE_gguf-inspector"))
        .arg("inspect")
        .arg(&path)
        .output()
        .unwrap();
    assert!(table.status.success());
    let table = String::from_utf8(table.stdout).unwrap();
    assert!(table.contains("GGUF v3  alignment 32  architecture unknown  metadata 1  tensors 1"));
    assert!(table.contains("NAME"));
    assert!(table.contains("x"));
    assert!(table.contains("Q4_0"));
    assert!(table.contains("Total tensor storage: 36 bytes"));
    remove_file(path).unwrap();
}

#[test]
fn configurable_limits_reject_oversized_file_and_counts() {
    let bytes = empty_fixture(3);
    let limits = Limits {
        max_file_size: 10,
        ..Limits::default()
    };
    assert!(inspect_with_limits(Cursor::new(bytes), &limits)
        .unwrap_err()
        .to_string()
        .contains("exceeds limit"));

    let mut bytes = empty_fixture(3);
    bytes[8..16].copy_from_slice(&1u64.to_le_bytes());
    let limits = Limits {
        max_tensors: 0,
        ..Limits::default()
    };
    assert!(inspect_with_limits(Cursor::new(bytes), &limits)
        .unwrap_err()
        .to_string()
        .contains("header count exceeds"));
}

#[test]
fn configurable_string_and_dimension_limits_include_offsets() {
    let bytes = fixture(0);
    let limits = Limits {
        max_string_bytes: 3,
        ..Limits::default()
    };
    let error = inspect_with_limits(Cursor::new(bytes), &limits)
        .unwrap_err()
        .to_string();
    assert!(error.contains("string length"));
    assert!(error.contains("byte"));

    let mut bytes = fixture(0);
    // The tensor descriptor's dimension count follows the tensor name.
    let name_start = bytes
        .windows(9)
        .rposition(|w| w == [1, 0, 0, 0, 0, 0, 0, 0, b'x'])
        .unwrap();
    let ndim_position = name_start + 9;
    bytes[ndim_position..ndim_position + 4].copy_from_slice(&2u32.to_le_bytes());
    let limits = Limits {
        max_dimensions: 1,
        ..Limits::default()
    };
    let error = inspect_with_limits(Cursor::new(bytes), &limits)
        .unwrap_err()
        .to_string();
    assert!(error.contains("dimension count"));
    assert!(error.contains("byte"));
}

#[test]
fn inspects_sparse_file_without_reading_tensor_payload() {
    use std::fs::{remove_file, OpenOptions};
    use std::io::{Seek, SeekFrom, Write};

    let path = std::env::temp_dir().join(format!("gguf-sparse-{}.gguf", std::process::id()));
    let mut file = OpenOptions::new()
        .create(true)
        .truncate(true)
        .read(true)
        .write(true)
        .open(&path)
        .unwrap();
    let bytes = fixture(0);
    file.write_all(&bytes).unwrap();
    // Extend the file sparsely; the fixture's tensor descriptor only needs 36 payload bytes.
    file.seek(SeekFrom::End(0)).unwrap();
    file.set_len(2 * 1024 * 1024 * 1024).unwrap();
    let report = inspect(file).unwrap();
    assert_eq!(report.total_storage_bytes, 36);
    remove_file(path).unwrap();
}
