use std::{
    env,
    path::{Path, PathBuf},
    process::ExitCode,
};
use wal_timeline_inspector::{directory_manifest, inspect_segments, read_manifest, Limits};

fn run() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let mut manifest = None;
    let mut directory = None;
    let mut limits = Limits::default();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--manifest" => {
                manifest = Some(PathBuf::from(
                    args.next().ok_or("--manifest requires a path")?,
                ))
            }
            "--directory" => {
                directory = Some(PathBuf::from(
                    args.next().ok_or("--directory requires a path")?,
                ))
            }
            "--max-bytes" => {
                limits.max_bytes = args
                    .next()
                    .ok_or("--max-bytes requires an integer")?
                    .parse()
                    .map_err(|_| "invalid --max-bytes")?
            }
            "--max-records" => {
                limits.max_records = args
                    .next()
                    .ok_or("--max-records requires an integer")?
                    .parse()
                    .map_err(|_| "invalid --max-records")?
            }
            "--max-segments" => {
                limits.max_segments = args
                    .next()
                    .ok_or("--max-segments requires an integer")?
                    .parse()
                    .map_err(|_| "invalid --max-segments")?
            }
            "--help" | "-h" => {
                println!("Usage: wal-timeline-inspector (--manifest FILE | --directory DIR) [--max-bytes N] [--max-records N] [--max-segments N]\nFormat: WAL1 header + sequence/length/CRC32 records; see README.md");
                return Ok(());
            }
            _ => return Err(format!("unexpected argument: {arg}")),
        }
    }
    if manifest.is_some() == directory.is_some() {
        return Err("specify exactly one of --manifest or --directory".into());
    }
    let (specs, base) = if let Some(path) = manifest {
        let base = path.parent().unwrap_or(Path::new(".")).to_path_buf();
        (read_manifest(&path).map_err(|e| e.to_string())?, base)
    } else {
        let dir = directory.unwrap();
        (directory_manifest(&dir).map_err(|e| e.to_string())?, dir)
    };
    let report = inspect_segments(&specs, &base, limits).map_err(|e| e.to_string())?;
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
    );
    Ok(())
}
fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
