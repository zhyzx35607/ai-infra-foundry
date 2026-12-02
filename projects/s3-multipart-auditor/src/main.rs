use s3_multipart_auditor::{audit, parse, synthetic, Limits, Manifest};
use std::io::{self, Read};
use std::path::PathBuf;

fn main() {
    if let Err((code, message)) = run() {
        eprintln!("s3-multipart-auditor: {message}");
        std::process::exit(code);
    }
}

fn run() -> Result<(), (i32, String)> {
    let mut args = std::env::args().skip(1);
    let command = args.next().unwrap_or_else(|| "audit".into());
    let mut limits = Limits::default();
    let mut file: Option<PathBuf> = None;
    let mut kind = None;
    while let Some(arg) = args.next() {
        let value = || String::new();
        let _ = value;
        match arg.as_str() {
            "--input" => {
                file = Some(PathBuf::from(
                    args.next().ok_or((2, "--input requires a path".into()))?,
                ))
            }
            "--max-input-bytes" => limits.max_input_bytes = number(&mut args, &arg)?,
            "--max-parts" => limits.max_parts = number(&mut args, &arg)?,
            "--max-metadata-bytes" => limits.max_metadata_bytes = number(&mut args, &arg)?,
            "--max-metadata-entries" => limits.max_metadata_entries = number(&mut args, &arg)?,
            "--max-metadata-key-bytes" => limits.max_metadata_key_bytes = number(&mut args, &arg)?,
            "--max-metadata-value-bytes" => {
                limits.max_metadata_value_bytes = number(&mut args, &arg)?
            }
            "--kind" => {
                kind = Some(
                    args.next()
                        .ok_or((2, "--kind requires a state name".into()))?,
                )
            }
            "--help" | "-h" => {
                println!("Usage: s3-multipart-auditor [audit [--input PATH] [limits]] | generate --kind STATE\nReads JSON from stdin by default; emits one versioned JSON report.");
                return Ok(());
            }
            other => return Err((2, format!("unknown argument {other}"))),
        }
    }
    let manifest: Manifest = match command.as_str() {
        "generate" => synthetic(kind.as_deref().unwrap_or("valid")).map_err(|e| (2, e))?,
        "audit" => {
            let mut bytes = Vec::new();
            if let Some(path) = file {
                std::fs::File::open(path)
                    .map_err(|e| (1, e.to_string()))?
                    .take(limits.max_input_bytes.saturating_add(1) as u64)
                    .read_to_end(&mut bytes)
                    .map_err(|e| (1, e.to_string()))?;
            } else {
                io::stdin()
                    .take(limits.max_input_bytes.saturating_add(1) as u64)
                    .read_to_end(&mut bytes)
                    .map_err(|e| (1, e.to_string()))?;
            }
            parse(&bytes, &limits).map_err(|e| (1, e))?
        }
        _ => return Err((2, format!("unknown command {command}"))),
    };
    if command == "generate" {
        println!(
            "{}",
            serde_json::to_string_pretty(&manifest).map_err(|e| (1, e.to_string()))?
        );
    } else {
        let report = audit(&manifest);
        println!(
            "{}",
            serde_json::to_string(&report).map_err(|e| (1, e.to_string()))?
        );
    }
    Ok(())
}

fn number<T: std::str::FromStr>(
    args: &mut impl Iterator<Item = String>,
    option: &str,
) -> Result<T, (i32, String)> {
    args.next()
        .ok_or_else(|| (2, format!("{option} requires a value")))?
        .parse()
        .map_err(|_| (2, format!("invalid numeric value for {option}")))
}
