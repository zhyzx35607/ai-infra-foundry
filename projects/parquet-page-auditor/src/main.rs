use parquet_page_auditor::{audit_path_with_limits, Limits};
use std::{env, process::ExitCode};

fn main() -> ExitCode {
    let mut limits = Limits::default();
    let mut paths = Vec::new();
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        let setting = match arg.as_str() {
            "--max-file-bytes" => Some(0),
            "--max-metadata-bytes" => Some(1),
            "--max-nesting-depth" => Some(2),
            _ => None,
        };
        if let Some(kind) = setting {
            let Some(value) = args.next().and_then(|v| v.parse::<u64>().ok()) else {
                eprintln!("{arg} requires a non-negative integer");
                return ExitCode::from(2);
            };
            match kind {
                0 => limits.max_file_bytes = value,
                1 => limits.max_metadata_bytes = usize::try_from(value).unwrap_or(usize::MAX),
                _ => limits.max_nesting_depth = u8::try_from(value).unwrap_or(u8::MAX),
            }
        } else if arg == "--help" || arg == "-h" {
            println!("Usage: parquet-page-auditor [--max-file-bytes N] [--max-metadata-bytes N] [--max-nesting-depth N] <file> [file ...]");
            return ExitCode::SUCCESS;
        } else if arg.starts_with('-') {
            eprintln!("unknown option: {arg}");
            return ExitCode::from(2);
        } else {
            paths.push(arg);
        }
    }
    if paths.is_empty() {
        eprintln!("Usage: parquet-page-auditor [limits] <file> [file ...]");
        return ExitCode::from(2);
    }
    let mut failed = false;
    for path in paths {
        let output = match audit_path_with_limits(&path, limits) {
            Ok(r) => serde_json::to_value(r)
                .unwrap_or_else(|e| serde_json::json!({"file":path,"error":e.to_string()})),
            Err(e) => {
                serde_json::json!({"file":path,"error":e.to_string(),"diagnostics":[{"code":"PARQUET_IO_ERROR","severity":"error"}]})
            }
        };
        if output
            .get("diagnostics")
            .and_then(|v| v.as_array())
            .is_some_and(|a| !a.is_empty())
            || output.get("error").is_some()
        {
            failed = true;
        }
        println!("{}", output);
    }
    if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}
