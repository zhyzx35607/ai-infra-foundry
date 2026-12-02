use safetensors_file_auditor::{audit, Limits};
use std::fs::File;
use std::io::{self, BufReader};

fn usage() {
    eprintln!("usage: safetensors-file-auditor [--hash-data] [--max-header BYTES] [--max-tensors COUNT] [--max-metadata-entries COUNT] [--max-metadata-bytes BYTES] FILE");
}

fn main() {
    let mut limits = Limits::default();
    let mut hash = false;
    let mut path = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        if arg == "--hash-data" {
            hash = true;
        } else if let Some(slot) = match arg.as_str() {
            "--max-header" => Some(&mut limits.max_header_size),
            "--max-tensors" => Some(&mut limits.max_tensors),
            "--max-metadata-entries" => Some(&mut limits.max_metadata_entries),
            "--max-metadata-bytes" => Some(&mut limits.max_metadata_bytes),
            _ => None,
        } {
            let Some(value) = args.next().and_then(|v| v.parse().ok()) else {
                usage();
                std::process::exit(2);
            };
            *slot = value;
        } else if arg.starts_with('-') || path.replace(arg).is_some() {
            usage();
            std::process::exit(2);
        }
    }
    let Some(path) = path else {
        usage();
        std::process::exit(2);
    };
    let result = (|| -> io::Result<_> {
        let file = File::open(path)?;
        audit(&mut BufReader::new(file), &limits, hash)
    })();
    match result {
        Ok(report) => {
            println!(
                "{}",
                serde_json::to_string(&report).expect("serializing report")
            );
        }
        Err(error) => {
            eprintln!("safetensors-file-auditor: {error}");
            std::process::exit(1);
        }
    }
}
