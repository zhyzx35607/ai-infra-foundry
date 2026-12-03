use flate2::write::ZlibEncoder;
use flate2::Compression;
use git_pack_auditor::{audit, Limits};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::process::Command;

fn sha256(bytes: &[u8]) -> Vec<u8> {
    Sha256::digest(bytes).to_vec()
}

#[test]
fn infers_sha256_and_audits_index_and_reachability() {
    let data = b"sha256 object";
    let object_header = format!("blob {}\0", data.len());
    let mut object_hash_input = object_header.into_bytes();
    object_hash_input.extend_from_slice(data);
    let object_id = sha256(&object_hash_input);

    let mut pack = b"PACK\0\0\0\x02\0\0\0\x01".to_vec();
    let offset = pack.len() as u64;
    pack.push(0x30 | data.len() as u8);
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).unwrap();
    pack.extend_from_slice(&encoder.finish().unwrap());
    let crc = crc32fast::hash(&pack[offset as usize..]);
    let pack_checksum = sha256(&pack);
    pack.extend_from_slice(&pack_checksum);

    let mut index = b"\xfftOc\0\0\0\x02".to_vec();
    for bucket in 0..256 {
        let count = u32::from(object_id[0] <= bucket as u8);
        index.extend_from_slice(&count.to_be_bytes());
    }
    index.extend_from_slice(&object_id);
    index.extend_from_slice(&crc.to_be_bytes());
    index.extend_from_slice(&(offset as u32).to_be_bytes());
    index.extend_from_slice(&pack_checksum);
    let index_checksum = sha256(&index);
    index.extend_from_slice(&index_checksum);

    let root = object_id
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let report = audit(
        pack.as_slice(),
        Some(&index),
        std::slice::from_ref(&root),
        Limits::default(),
    )
    .unwrap();

    assert_eq!(report.hash_algorithm, "sha256");
    assert_eq!(report.object_count, 1);
    assert_eq!(report.reachable_objects, 1);
    assert!(report.index.unwrap().index_checksum_valid);

    let directory = tempfile::tempdir().unwrap();
    let pack_path = directory.path().join("objects.pack");
    std::fs::write(&pack_path, &pack).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_git-pack-auditor"))
        .args(["audit", "--pack"])
        .arg(&pack_path)
        .args(["--hash", "sha256", "--root"])
        .arg(root)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let cli_report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(cli_report["hash_algorithm"], "sha256");
    assert_eq!(cli_report["summary"]["reachable_count"], 1);
}
