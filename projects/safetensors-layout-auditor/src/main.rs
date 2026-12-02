use safetensors_layout_auditor::{audit_path, Limits};
use std::{env, path::PathBuf, process};

fn main() {
    let mut args = env::args().skip(1);
    let Some(path) = args.next() else {
        eprintln!(
            "usage: safetensors-audit <file> [--max-header N] [--max-tensors N] [--max-metadata N] [--max-rank N] [--max-nesting N]"
        );
        process::exit(2);
    };
    let mut limits = Limits::default();
    while let Some(flag) = args.next() {
        let value = args
            .next()
            .unwrap_or_default()
            .parse::<u64>()
            .unwrap_or_else(|_| {
                eprintln!("invalid value for {flag}");
                process::exit(2)
            });
        match flag.as_str() {
            "--max-header" => limits.max_header_bytes = value,
            "--max-tensors" => limits.max_tensors = usize::try_from(value).unwrap_or(usize::MAX),
            "--max-metadata" => {
                limits.max_metadata_bytes = usize::try_from(value).unwrap_or(usize::MAX)
            }
            "--max-rank" => limits.max_rank = usize::try_from(value).unwrap_or(usize::MAX),
            "--max-nesting" => limits.max_nesting = usize::try_from(value).unwrap_or(usize::MAX),
            _ => {
                eprintln!("unknown option: {flag}");
                process::exit(2);
            }
        }
    }
    let report = match audit_path(&PathBuf::from(path), &limits) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("read error: {e}");
            process::exit(2);
        }
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&report).expect("report serializes")
    );
    process::exit(report.exit_code());
}
