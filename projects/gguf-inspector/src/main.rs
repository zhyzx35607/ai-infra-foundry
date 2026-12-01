use gguf_inspector::inspect;
use std::fs::File;
use std::process::ExitCode;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(path) = args.next() else {
        eprintln!("usage: gguf-inspector <file.gguf> [--json]");
        return ExitCode::from(2);
    };
    let json = args.any(|a| a == "--json");
    match File::open(&path)
        .map_err(gguf_inspector::Error::from)
        .and_then(inspect)
    {
        Ok(report) if json => match serde_json::to_string_pretty(&report) {
            Ok(s) => {
                println!("{s}");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprintln!("serialization error: {e}");
                ExitCode::FAILURE
            }
        },
        Ok(report) => {
            println!(
                "GGUF v{}  alignment {}  metadata {}  tensors {}",
                report.version,
                report.alignment,
                report.metadata.len(),
                report.tensors.len()
            );
            println!(
                "{:<32} {:<16} {:>12} {:>14} {:>14}",
                "NAME", "SHAPE", "GGML TYPE", "OFFSET", "STORAGE BYTES"
            );
            for t in &report.tensors {
                let shape = t
                    .dimensions
                    .iter()
                    .map(u64::to_string)
                    .collect::<Vec<_>>()
                    .join("×");
                println!(
                    "{:<32} {:<16} {:>12} {:>14} {:>14}",
                    t.name, shape, t.ggml_type, t.offset, t.storage_bytes
                );
            }
            println!("Total tensor storage: {} bytes", report.total_storage_bytes);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{}: {e}", path);
            ExitCode::FAILURE
        }
    }
}
