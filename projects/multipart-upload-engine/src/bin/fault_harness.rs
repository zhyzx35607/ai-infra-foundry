use multipart_upload_engine::{FilePartStore, UploadEngine};
use std::{env,io::Cursor,path::PathBuf};

fn main() { if let Err(e)=run() { eprintln!("fault-harness: {e}"); std::process::exit(1); } }
fn run()->Result<(),Box<dyn std::error::Error>> {
    let args:Vec<String>=env::args().collect(); let seed=args.get(1).map(String::as_str).unwrap_or("363");
    let base=PathBuf::from(args.get(2).map(String::as_str).unwrap_or("fault-run")); std::fs::create_dir_all(&base)?;
    let id=format!("seed-{seed}"); let manifest=base.join("manifest.json"); let store=FilePartStore::new(base.join("parts"))?;
    let mut engine=UploadEngine::create(&id,4,64,&manifest,store)?;
    // Fixed seeded schedule: reordered parts, an idempotent duplicate, missing part, and rejected corruption.
    let mut report=vec![format!("seed={seed}")];
    for (n,bytes) in [(4,b"delta".as_slice()),(2,b"bravo"),(1,b"alpha")] { engine.put_part(n,&mut Cursor::new(bytes),None)?; report.push(format!("accepted={n}")); }
    engine.put_part(2,&mut Cursor::new(b"bravo"),None)?; report.push("duplicate=accepted-idempotently".into());
    report.push(format!("missing={}",matches!(engine.complete(None),Err(multipart_upload_engine::UploadError::Incomplete(_)))));
    report.push(format!("corrupt_checksum_rejected={}",matches!(engine.put_part(3,&mut Cursor::new(b"wrong"),Some("bad")),Err(multipart_upload_engine::UploadError::ChecksumMismatch))));
    drop(engine);
    let store=FilePartStore::new(base.join("parts"))?; let mut recovered=UploadEngine::recover(&manifest,store)?; recovered.put_part(3,&mut Cursor::new(b"charlie"),None)?;
    recovered.reconcile()?; report.push(format!("recovered_parts={}",recovered.manifest().parts.len())); let (sha,size)=recovered.complete(None)?; report.push(format!("completed_size={size}")); report.push(format!("object_sha256={sha}"));
    println!("{}",report.join("\n")); Ok(())
}
