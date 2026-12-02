use std::env;
use std::fs::{File, OpenOptions};
use std::io::{Seek, SeekFrom};
use std::path::PathBuf;
use wal_recovery_engine::{recover, Limits};

fn main() {
    if let Err(error) = run() {
        eprintln!("wal-recovery: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut path: Option<PathBuf> = None;
    let mut repair = false;
    let mut limits = Limits::default();
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--repair" => repair = true,
            "--max-bytes" => limits.max_bytes = value(args.next(), "--max-bytes")?,
            "--max-records" => limits.max_records = value(args.next(), "--max-records")?,
            "--max-payload-bytes" => {
                limits.max_payload_bytes = value(args.next(), "--max-payload-bytes")?
            }
            "--help" | "-h" => {
                println!("Usage: wal-recovery [--repair] [--max-bytes N] [--max-records N] [--max-payload-bytes N] LOG\nReports deterministic replay and the last committed boundary. --repair truncates the log to that boundary.");
                return Ok(());
            }
            option if option.starts_with('-') => {
                return Err(format!("unknown option: {option}").into())
            }
            file => {
                if path.replace(PathBuf::from(file)).is_some() {
                    return Err("exactly one log path is required".into());
                }
            }
        }
    }
    let path = path.ok_or("missing log path")?;
    let file = File::open(&path)?;
    let report = recover(file, limits)?;
    println!("{}", serde_json::to_string_pretty(&report)?);
    if repair && report.valid_prefix_bytes < report.input_bytes {
        let mut file = OpenOptions::new().write(true).open(&path)?;
        file.seek(SeekFrom::Start(report.valid_prefix_bytes))?;
        file.set_len(report.valid_prefix_bytes)?;
        file.sync_all()?;
    }
    Ok(())
}

fn value<T: std::str::FromStr>(
    value: Option<String>,
    option: &str,
) -> Result<T, Box<dyn std::error::Error>> {
    value
        .ok_or_else(|| format!("{option} requires a value").into())
        .and_then(|text| {
            text.parse()
                .map_err(|_| format!("invalid value for {option}").into())
        })
}
