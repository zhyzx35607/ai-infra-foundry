use flate2::write::ZlibEncoder;
use flate2::Compression;
use serde_json::Value;
use sha1::{Digest, Sha1};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

struct FixtureDir(PathBuf);

impl FixtureDir {
    fn new() -> Self {
        let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join(format!(".cli-fixture-{}-{id}", std::process::id()));
        fs::create_dir(&path).expect("create fixture directory in the crate workspace");
        Self(path)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for FixtureDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Clone)]
struct Object {
    id: [u8; 20],
    offset: u32,
    crc: u32,
}

fn git_blob_id(data: &[u8]) -> [u8; 20] {
    let mut hash = Sha1::new();
    hash.update(format!("blob {}\0", data.len()).as_bytes());
    hash.update(data);
    hash.finalize().into()
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in bytes {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            let mask = 0u32.wrapping_sub(crc & 1);
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn fixture_pack(payloads: &[&[u8]]) -> (Vec<u8>, Vec<Object>) {
    let mut pack = b"PACK\0\0\0\x02".to_vec();
    pack.extend_from_slice(&(payloads.len() as u32).to_be_bytes());
    let mut objects = Vec::with_capacity(payloads.len());
    for payload in payloads {
        let offset = pack.len() as u32;
        let mut entry = vec![0x30 | payload.len() as u8];
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(payload).unwrap();
        entry.extend_from_slice(&encoder.finish().unwrap());
        objects.push(Object {
            id: git_blob_id(payload),
            offset,
            crc: crc32(&entry),
        });
        pack.extend_from_slice(&entry);
    }
    let checksum = Sha1::digest(&pack);
    pack.extend_from_slice(&checksum);
    (pack, objects)
}

fn fixture_index(pack: &[u8], rows: &[Object], offsets: Option<&[u32]>) -> Vec<u8> {
    let mut index = b"\xfftOc\0\0\0\x02".to_vec();
    for bucket in 0..256 {
        let count = rows
            .iter()
            .filter(|row| usize::from(row.id[0]) <= bucket)
            .count() as u32;
        index.extend_from_slice(&count.to_be_bytes());
    }
    for row in rows {
        index.extend_from_slice(&row.id);
    }
    for row in rows {
        index.extend_from_slice(&row.crc.to_be_bytes());
    }
    for (i, row) in rows.iter().enumerate() {
        let offset = offsets.map_or(row.offset, |values| values[i]);
        index.extend_from_slice(&offset.to_be_bytes());
    }
    index.extend_from_slice(&pack[pack.len() - 20..]);
    let checksum = Sha1::digest(&index);
    index.extend_from_slice(&checksum);
    index
}

fn write_inputs(dir: &FixtureDir, pack: &[u8], index: &[u8]) -> (PathBuf, PathBuf) {
    let pack_path = dir.path("objects.pack");
    let index_path = dir.path("objects.idx");
    fs::write(&pack_path, pack).unwrap();
    fs::write(&index_path, index).unwrap();
    (pack_path, index_path)
}

fn audit(pack_path: &Path, index_path: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_git-pack-auditor"))
        .arg("audit")
        .arg(pack_path)
        .arg("--index")
        .arg(index_path)
        .output()
        .expect("run auditor CLI")
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn audits_valid_index_pack_and_reports_count() {
    let dir = FixtureDir::new();
    let (pack, objects) = fixture_pack(&[b"hello"]);
    let index = fixture_index(&pack, &objects, None);
    let (pack_path, index_path) = write_inputs(&dir, &pack, &index);

    let output = audit(&pack_path, &index_path);
    assert_eq!(output.status.code(), Some(0), "{}", stderr(&output));
    let report: Value = serde_json::from_slice(&output.stdout).expect("JSON report");
    assert_eq!(report["summary"]["object_count"], 1);
    assert_eq!(report["summary"]["pack_bytes"], pack.len());
    assert!(report["pack_checksum_valid"].as_bool().unwrap());
    assert!(report["index"]["index_checksum_valid"].as_bool().unwrap());
}

#[test]
fn rejects_corrupt_index_and_pack_checksums() {
    let dir = FixtureDir::new();
    let (pack, objects) = fixture_pack(&[b"hello"]);
    let index = fixture_index(&pack, &objects, None);

    let mut bad_index = index.clone();
    *bad_index.last_mut().unwrap() ^= 1;
    let (pack_path, index_path) = write_inputs(&dir, &pack, &bad_index);
    let output = audit(&pack_path, &index_path);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("checksum"), "{}", stderr(&output));
    let report: Value = serde_json::from_slice(&output.stdout).expect("checksum finding JSON");
    assert_eq!(report["ok"], false);
    assert!(report["findings"][0].as_str().unwrap().contains("checksum"));

    let mut bad_pack = pack.clone();
    *bad_pack.last_mut().unwrap() ^= 1;
    let (pack_path, index_path) = write_inputs(&dir, &bad_pack, &index);
    let output = audit(&pack_path, &index_path);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("checksum"), "{}", stderr(&output));
}

#[test]
fn rejects_misordered_ids_and_invalid_offsets() {
    let dir = FixtureDir::new();
    let (pack, objects) = fixture_pack(&[b"hello", b"world"]);
    let mut reverse_rows = objects.clone();
    reverse_rows.sort_by_key(|row| row.id);
    reverse_rows.reverse();
    let index = fixture_index(&pack, &reverse_rows, None);
    let (pack_path, index_path) = write_inputs(&dir, &pack, &index);
    let output = audit(&pack_path, &index_path);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("ordering"), "{}", stderr(&output));

    let sorted_rows = {
        let mut rows = objects;
        rows.sort_by_key(|row| row.id);
        rows
    };
    let mut sorted_offsets: Vec<u32> = sorted_rows.iter().map(|row| row.offset).collect();
    sorted_offsets[0] = 0;
    let index = fixture_index(&pack, &sorted_rows, Some(&sorted_offsets));
    let (pack_path, index_path) = write_inputs(&dir, &pack, &index);
    let output = audit(&pack_path, &index_path);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("offset"), "{}", stderr(&output));
}

#[test]
fn rejects_truncated_index_input() {
    let dir = FixtureDir::new();
    let (pack, objects) = fixture_pack(&[b"hello"]);
    let mut index = fixture_index(&pack, &objects, None);
    index.truncate(index.len() - 21);
    let (pack_path, index_path) = write_inputs(&dir, &pack, &index);
    let output = audit(&pack_path, &index_path);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("truncated"), "{}", stderr(&output));
}
