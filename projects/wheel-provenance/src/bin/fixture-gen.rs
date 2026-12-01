use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use flate2::{write::DeflateEncoder, Compression};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::{env, fs, path::PathBuf};
fn crc(b: &[u8]) -> u32 {
    crc32fast::hash(b)
}
fn zip(entries: &[(String, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let n = name.as_bytes();
        let start = out.len() as u32;
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(data).unwrap();
        let compressed = enc.finish().unwrap();
        out.extend_from_slice(&[0x50, 0x4b, 3, 4, 20, 0, 0, 0, 8, 0, 0, 0, 0, 0]);
        out.extend_from_slice(&crc(data).to_le_bytes());
        out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(n.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(n);
        out.extend_from_slice(&compressed);
        let mut c = Vec::new();
        c.extend_from_slice(&[0x50, 0x4b, 1, 2, 20, 0, 20, 0, 0, 0, 8, 0, 0, 0, 0, 0]);
        c.extend_from_slice(&crc(data).to_le_bytes());
        c.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        c.extend_from_slice(&(data.len() as u32).to_le_bytes());
        c.extend_from_slice(&(n.len() as u16).to_le_bytes());
        c.extend_from_slice(&[0; 12]);
        c.extend_from_slice(&start.to_le_bytes());
        c.extend_from_slice(n);
        central.extend(c)
    }
    let off = out.len() as u32;
    out.extend(central);
    let size = out.len() as u32 - off;
    let count = entries.len() as u16;
    out.extend_from_slice(&[0x50, 0x4b, 5, 6, 0, 0, 0, 0]);
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}
fn main() {
    let dir = PathBuf::from(env::args_os().nth(1).unwrap_or_else(|| "fixtures".into()));
    fs::create_dir_all(&dir).unwrap();
    let metadata = b"Metadata-Version: 2.1\nName: demo\nVersion: 1.0\n".to_vec();
    let digest = URL_SAFE_NO_PAD.encode(Sha256::digest(&metadata));
    let record = format!(
        "demo-1.0.dist-info/METADATA,sha256={digest},{}\ndemo-1.0.dist-info/RECORD,,\n",
        metadata.len()
    )
    .into_bytes();
    let files = vec![
        (
            "demo-1.0-py3-none-any.whl",
            vec![
                (
                    "demo-1.0.dist-info/METADATA".to_string(),
                    metadata.clone(),
                ),
                ("demo-1.0.dist-info/RECORD".to_string(), record.clone()),
            ],
        ),
        (
            "demo-1.0-py3-none-any.whl",
            vec![("demo-1.0.dist-info/METADATA".to_string(), b"Metadata-Version: 2.1\nName: demo\nVersion: 1.0\n".to_vec()), ("demo-1.0.dist-info/RECORD".to_string(), b"demo-1.0.dist-info/METADATA,sha256=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA,47\ndemo-1.0.dist-info/RECORD,,\n".to_vec())],
        ),
        (
            "demo-traversal-py3-none-any.whl",
            vec![("../escape".to_string(), b"x".to_vec())],
        ),
        (
            "demo-large-py3-none-any.whl",
            vec![(
                "demo-1.0.dist-info/METADATA".to_string(),
                vec![b'A'; 100_000],
            )],
        ),
    ];
    for (index, (name, e)) in files.into_iter().enumerate() {
        let output = if index == 1 {
            "tampered-demo-1.0-py3-none-any.whl"
        } else {
            name
        };
        fs::write(dir.join(output), zip(&e)).unwrap();
    }
}
