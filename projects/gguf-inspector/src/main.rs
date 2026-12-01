use gguf_inspector::{inspect_with_limits, Limits};
use std::fs::File;
use std::process::ExitCode;

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let command = args.next().ok_or_else(usage)?;
    if command == "-h" || command == "--help" {
        return Err(usage());
    }
    if command != "inspect" && command != "verify" {
        return Err(usage());
    }
    let path = args.next().ok_or_else(usage)?;
    let mut limits = Limits::default();
    let mut json = false;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--json" if command == "inspect" => json = true,
            "--max-file-size" => limits.max_file_size = number(&mut args, &arg)?,
            "--max-metadata-entries" => limits.max_metadata_entries = number(&mut args, &arg)?,
            "--max-nesting" => limits.max_nesting = number(&mut args, &arg)? as usize,
            "--max-tensors" => limits.max_tensors = number(&mut args, &arg)?,
            "--max-string-bytes" => limits.max_string_bytes = number(&mut args, &arg)?,
            "--max-dimensions" => {
                limits.max_dimensions = u32::try_from(number(&mut args, &arg)?)
                    .map_err(|_| format!("invalid number for {arg}"))?
            }
            "--max-array-items" => limits.max_array_items = number(&mut args, &arg)?,
            _ => return Err(format!("unknown option {arg:?}\n{}", usage())),
        }
    }
    let report = File::open(&path)
        .map_err(|e| format!("{path}: {e}"))
        .and_then(|file| inspect_with_limits(file, &limits).map_err(|e| format!("{path}: {e}")))?;
    if command == "verify" {
        println!(
            "verified {}: {} tensors, {} metadata entries, {} tensor bytes",
            path,
            report.tensors.len(),
            report.metadata.len(),
            report.total_storage_bytes
        );
    } else if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?
        );
    } else {
        println!(
            "GGUF v{}  alignment {}  architecture {}  metadata {}  tensors {}",
            report.version,
            report.alignment,
            report.architecture.as_deref().unwrap_or("unknown"),
            report.metadata.len(),
            report.tensors.len()
        );
        println!(
            "{:<32} {:<16} {:<12} {:>14} {:>14}",
            "NAME", "SHAPE", "GGML TYPE", "OFFSET", "STORAGE BYTES"
        );
        for tensor in &report.tensors {
            let shape = tensor
                .dimensions
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join("×");
            println!(
                "{:<32} {:<16} {:<12} {:>14} {:>14}",
                tensor.name, shape, tensor.quantization, tensor.offset, tensor.storage_bytes
            );
        }
        println!("Total tensor storage: {} bytes", report.total_storage_bytes);
    }
    Ok(())
}

fn number(args: &mut impl Iterator<Item = String>, option: &str) -> Result<u64, String> {
    args.next()
        .ok_or_else(|| format!("missing value for {option}"))?
        .parse()
        .map_err(|_| format!("invalid number for {option}"))
}

fn usage() -> String {
    "usage: gguf-inspector <inspect|verify> <file.gguf> [--json] [--max-file-size N] [--max-metadata-entries N] [--max-nesting N] [--max-tensors N] [--max-string-bytes N] [--max-dimensions N] [--max-array-items N]".into()
}
