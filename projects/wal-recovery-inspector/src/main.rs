use std::{env, error::Error, fs, path::PathBuf};
use wal_recovery_inspector::{analyze, encode_log, RecordType};

fn main() {
    if let Err(error) = run() {
        eprintln!("wal-recovery-inspector: {error}");
        std::process::exit(2);
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("inspect") => {
            let path = PathBuf::from(args.next().ok_or("inspect requires WAL path")?);
            if args.next().is_some() {
                return Err("inspect takes one path".into());
            }
            let report = analyze(&fs::read(path)?)?;
            println!("{}", report.to_json());
        }
        Some("crash") => {
            let output = PathBuf::from(args.next().ok_or("crash requires output path")?);
            let truncate = args
                .next()
                .ok_or("crash requires truncation byte count")?
                .parse::<usize>()?;
            if args.next().is_some() {
                return Err("crash takes an output path and truncation byte count".into());
            }
            let clean = encode_log(&[
                (1, RecordType::Data, b"begin transaction".to_vec()),
                (2, RecordType::Data, b"write page".to_vec()),
                (3, RecordType::Commit, vec![]),
                (4, RecordType::Data, b"uncommitted after commit".to_vec()),
                (5, RecordType::Commit, vec![]),
            ])?;
            let length = clean.len().saturating_sub(truncate);
            fs::write(output, &clean[..length])?;
        }
        Some("--help") | Some("-h") | None => {
            println!("Usage: wal-recovery-inspector inspect WAL\n       wal-recovery-inspector crash OUTPUT TRUNCATION_BYTES");
        }
        Some(command) => return Err(format!("unknown command {command}").into()),
    }
    Ok(())
}
