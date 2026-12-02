use object_store_gc_planner::{parse_index, parse_manifest, plan};
use std::fs::File;
use std::io::{BufReader, Write};
use std::path::PathBuf;

fn run() -> Result<(), String> {
    let mut args = std::env::args_os().skip(1);
    let manifest = args.next().map(PathBuf::from).ok_or("usage: object-store-gc-planner MANIFEST.json OBJECTS.jsonl")?;
    let index = args.next().map(PathBuf::from).ok_or("usage: object-store-gc-planner MANIFEST.json OBJECTS.jsonl")?;
    if args.next().is_some() { return Err("too many arguments".into()); }
    let manifest = parse_manifest(File::open(manifest).map_err(|e| e.to_string())?)?;
    let (records, malformed) = parse_index(BufReader::new(File::open(index).map_err(|e| e.to_string())?))?;
    let report = plan(&manifest, &records, malformed);
    serde_json::to_writer_pretty(std::io::stdout().lock(), &report).map_err(|e| e.to_string())?;
    std::io::stdout().lock().write_all(b"\n").map_err(|e| e.to_string())?;
    Ok(())
}
fn main() { if let Err(error) = run() { eprintln!("error: {error}"); std::process::exit(2); } }
