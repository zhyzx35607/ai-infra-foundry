use git_pack_index_inspector::{inspect, inspect_with_pack, lookup, Limits};
use sha1::{Digest, Sha1};
use std::io::Cursor;

fn fixture(oid: [u8; 20], offset: u64) -> Vec<u8> {
    let mut index = vec![0xff, b't', b'O', b'c'];
    index.extend_from_slice(&2u32.to_be_bytes());
    for bucket in 0..256 {
        index.extend_from_slice(&u32::from(bucket >= oid[0] as usize).to_be_bytes());
    }
    index.extend_from_slice(&oid);
    index.extend_from_slice(&0x1234_5678u32.to_be_bytes());
    let large = offset > 0x7fff_ffff;
    index.extend_from_slice(&(if large { 0x8000_0000u32 } else { offset as u32 }).to_be_bytes());
    if large {
        index.extend_from_slice(&offset.to_be_bytes());
    }
    index.extend_from_slice(&[0x55; 20]);
    let checksum = Sha1::digest(&index);
    index.extend_from_slice(&checksum);
    index
}

#[test]
fn reads_large_offsets_lookup_and_stable_json() {
    let oid = [0x27; 20];
    let parsed = inspect(Cursor::new(fixture(oid, 0x1_0000_0042)), Limits::default()).unwrap();
    assert_eq!(parsed.entries[0].offset, 0x1_0000_0042);
    assert_eq!(parsed.large_offset_count, 1);
    assert!(parsed.index_checksum_valid);
    assert_eq!(
        lookup(&parsed, &parsed.entries[0].oid)
            .unwrap()
            .unwrap()
            .crc32,
        0x1234_5678
    );
    let first = serde_json::to_string(&parsed).unwrap();
    let second = serde_json::to_string(&parsed).unwrap();
    assert_eq!(first, second);
}

#[test]
fn reports_truncation_table_errors_and_limits() {
    let valid = fixture([0; 20], 64);
    let error = inspect(Cursor::new(&valid[..valid.len() - 3]), Limits::default())
        .unwrap_err()
        .to_string();
    assert!(error.contains("byte offset"));
    let error = inspect(
        Cursor::new(valid.clone()),
        Limits {
            max_index_bytes: 16,
            ..Limits::default()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("byte limit"));
    let error = inspect(
        Cursor::new(valid.clone()),
        Limits {
            max_objects: 0,
            ..Limits::default()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(error.contains("object count"));
    let mut bad = valid;
    bad[8..12].copy_from_slice(&0u32.to_be_bytes());
    let summary = inspect(Cursor::new(bad), Limits::default()).unwrap();
    assert!(!summary.fanout_valid);
}

#[test]
fn pack_header_cross_check_and_streamed_range_crc() {
    let mut pack = b"PACK\0\0\0\x02\0\0\0\x01".to_vec();
    pack.extend_from_slice(&[1, 2, 3, 4]);
    pack.extend_from_slice(&[0; 20]);
    let crc = crc32fast::hash(&pack[12..16]);
    let mut index = fixture([1; 20], 12);
    let crc_start = 8 + 1024 + 20;
    index[crc_start..crc_start + 4].copy_from_slice(&crc.to_be_bytes());
    let index_hash_at = index.len() - 20;
    let digest = Sha1::digest(&index[..index_hash_at]);
    index[index_hash_at..].copy_from_slice(&digest);
    let result =
        inspect_with_pack(Cursor::new(index), Cursor::new(pack), Limits::default()).unwrap();
    let check = result.pack_header.unwrap();
    assert!(check.header_matches_index);
    assert!(check.object_ranges_valid);
}
