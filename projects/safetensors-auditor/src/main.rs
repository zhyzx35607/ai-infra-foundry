use safetensors_auditor::{inspect_shards, Limits, ShardReport};
use std::{env, process::ExitCode};

fn main() -> ExitCode {
    let mut limits = Limits::default();
    let mut json = false;
    let mut fail_on = "error".to_owned();
    let mut paths = Vec::new();
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" => json = true,
            "--checksum" => limits.checksums = true,
            "--max-header-bytes" => match args.next().and_then(|v| v.parse().ok()) {
                Some(v) => limits.max_header_bytes = v,
                None => return usage(),
            },
            "--max-tensors" => match args.next().and_then(|v| v.parse().ok()) {
                Some(v) => limits.max_tensors = v,
                None => return usage(),
            },
            "--fail-on" => match args.next() {
                Some(v) if ["never", "duplicate", "error"].contains(&v.as_str()) => fail_on = v,
                _ => return usage(),
            },
            "-h" | "--help" => {
                println!("usage: safetensors-auditor [--json] [--checksum] [--max-header-bytes N] [--max-tensors N] [--fail-on never|duplicate|error] FILE...");
                return ExitCode::SUCCESS;
            }
            _ if arg.starts_with('-') => return usage(),
            _ => paths.push(arg),
        }
    }
    if paths.is_empty() {
        return usage();
    }
    match inspect_shards(&paths, &limits) {
        Ok(report) => {
            if json {
                println!("{}", serde_json::to_string_pretty(&report).unwrap());
            } else {
                print_human(&report);
            }
            let has_duplicates = !report.diagnostics.is_empty();
            if has_duplicates && fail_on != "never" {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(error) => {
            if json {
                println!(
                    "{{\"diagnostics\":[{}]}}",
                    serde_json::to_string(&error.0).unwrap()
                );
            } else {
                eprintln!("{}", error);
            }
            ExitCode::FAILURE
        }
    }
}

fn print_human(report: &ShardReport) {
    for shard in &report.shards {
        println!(
            "{}: {} tensors, {} bytes (header {})",
            shard.path,
            shard.report.tensors.len(),
            shard.report.file_size,
            shard.report.header_bytes
        );
        for tensor in &shard.report.tensors {
            println!(
                "  {} {} {:?} bytes={} range={}..{}",
                tensor.name,
                tensor.dtype,
                tensor.shape,
                tensor.byte_length,
                tensor.start,
                tensor.end
            );
        }
    }
    for diagnostic in &report.diagnostics {
        println!("{}: {}", diagnostic.code, diagnostic.message);
    }
}

fn usage() -> ExitCode {
    eprintln!("usage: safetensors-auditor [--json] [--checksum] [--max-header-bytes N] [--max-tensors N] [--fail-on never|duplicate|error] FILE...");
    ExitCode::from(2)
}
