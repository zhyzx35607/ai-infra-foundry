use std::{env, fs};
use wasm_instance_snapshot::{capture, restore, Global, InstanceState, Limits, ValueType};

fn fixture() -> InstanceState {
    InstanceState { module_fingerprint: [0x34; 32], memory: (0..65536).map(|i| (i % 251) as u8).collect(), memory_max_pages: 2,
        globals: vec![Global { ty: ValueType::I32, mutable: true, bits: 123 }, Global { ty: ValueType::F64, mutable: false, bits: 0x3ff0_0000_0000_0000 }],
        table: vec![Some(0), None, Some(12)], table_max: 8 }
}
fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    if args.len() != 2 || args[1] != "roundtrip" { return Err("usage: wasm-snapshot roundtrip".into()); }
    let original = fixture();
    let encoded = capture(&original, Limits::default())?;
    let restored = restore(&encoded, &original.module_fingerprint, Limits::default())?;
    if restored != original { return Err("restored state differs from fixture".into()); }
    let truncated = restore(&encoded[..encoded.len()-1], &original.module_fingerprint, Limits::default());
    let oversized = restore(&encoded, &original.module_fingerprint, Limits { max_snapshot_bytes: encoded.len()-1, ..Limits::default() });
    let incompatible = restore(&encoded, &[0; 32], Limits::default());
    if truncated.is_ok() || oversized.is_ok() || incompatible.is_ok() { return Err("malformed fixture was accepted".into()); }
    let path = env::temp_dir().join(format!("wasm-snapshot-{}.bin", std::process::id()));
    fs::write(&path, &encoded)?;
    let reread = fs::read(&path)?;
    let _ = fs::remove_file(path);
    if restore(&reread, &original.module_fingerprint, Limits::default())? != original { return Err("file fixture changed state".into()); }
    println!("roundtrip=ok encoded_bytes={} restored=equivalent truncated=rejected oversized=rejected incompatible=rejected", encoded.len());
    Ok(())
}
fn main() { if let Err(e) = run() { eprintln!("error: {e}"); std::process::exit(2); } }
