use multipart_upload_engine::{FilePartStore, UploadEngine, UploadError};
use std::{env, io::Cursor, path::PathBuf};

fn main() {
    if let Err(error) = run() {
        eprintln!("fault-harness: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = env::args().collect();
    let seed = args.get(1).map(String::as_str).unwrap_or("363");
    let seed_value = seed.parse::<u64>()?;
    let base = PathBuf::from(args.get(2).map(String::as_str).unwrap_or("fault-run"));
    std::fs::create_dir_all(&base)?;
    let upload_id = format!("seed-{seed}");
    let manifest = base.join("manifest.json");
    let store = FilePartStore::new(base.join("parts"))?;
    let mut engine = UploadEngine::create(&upload_id, 4, 64, &manifest, store)?;
    let mut order = [1u32, 2, 3, 4];
    let mut state = seed_value;
    for index in (1..order.len()).rev() {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        order.swap(index, (state as usize) % (index + 1));
    }
    let parts = [b"alpha".as_slice(), b"bravo", b"charlie", b"delta"];
    let mut report = vec![format!("seed={seed}"), format!("order={order:?}")];
    for number in order.into_iter().filter(|number| *number != 3) {
        engine.put_part(number, &mut Cursor::new(parts[(number - 1) as usize]), None)?;
        report.push(format!("accepted={number}"));
    }
    engine.put_part(2, &mut Cursor::new(b"bravo"), None)?;
    report.push("duplicate=accepted-idempotently".into());
    report.push(format!(
        "missing_rejected={}",
        matches!(engine.complete(None), Err(UploadError::Incomplete(_)))
    ));
    report.push(format!(
        "bad_checksum_rejected={}",
        matches!(
            engine.put_part(3, &mut Cursor::new(b"wrong"), Some("bad")),
            Err(UploadError::ChecksumMismatch)
        )
    ));
    drop(engine);

    let store = FilePartStore::new(base.join("parts"))?;
    let mut recovered = UploadEngine::recover(&manifest, store)?;
    recovered.put_part(3, &mut Cursor::new(b"charlie"), None)?;
    recovered.reconcile()?;
    report.push(format!(
        "recovered_parts={}",
        recovered.manifest().parts.len()
    ));
    let (digest, size) = recovered.complete(None)?;
    report.push(format!("completed_size={size}"));
    report.push(format!("object_sha256={digest}"));
    println!("{}", report.join("\n"));
    Ok(())
}
