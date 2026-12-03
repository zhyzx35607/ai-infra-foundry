use canonical_json_engine::{canonicalize, Limits};
use std::io::{self, Read};
fn main() {
    let mut limits = Limits::default();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        if ![
            "--max-bytes",
            "--max-depth",
            "--max-collection",
            "--max-items",
        ]
        .contains(&flag)
        {
            eprintln!("unsupported option: {flag}");
            std::process::exit(2);
        }
        i += 1;
        let n = match args.get(i).and_then(|s| s.parse::<usize>().ok()) {
            Some(n) => n,
            None => {
                eprintln!("invalid value for {flag}");
                std::process::exit(2);
            }
        };
        match flag {
            "--max-bytes" => limits.max_bytes = n,
            "--max-depth" => limits.max_depth = n,
            "--max-collection" => limits.max_collection_len = n,
            _ => limits.max_items = n,
        }
        i += 1;
    }
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut input = Vec::new();
    let mut buffer = [0; 8192];
    let read_limit = limits.max_bytes.saturating_add(1);
    while input.len() < read_limit {
        let remaining = read_limit - input.len();
        let buffer_len = remaining.min(buffer.len());
        let count = match reader.read(&mut buffer[..buffer_len]) {
            Ok(count) => count,
            Err(_) => {
                eprintln!("failed to read stdin");
                std::process::exit(1);
            }
        };
        if count == 0 {
            break;
        }
        input.extend_from_slice(&buffer[..count]);
    }
    if limits.max_bytes == usize::MAX {
        let mut extra = [0];
        match reader.read(&mut extra) {
            Ok(0) => {}
            Ok(_) => {
                eprintln!(
                    "byte_limit at byte {}: input exceeds byte limit",
                    limits.max_bytes
                );
                std::process::exit(1);
            }
            Err(_) => {
                eprintln!("failed to read stdin");
                std::process::exit(1);
            }
        }
    }
    match canonicalize(&input, limits) {
        Ok(result) => {
            let canonical = String::from_utf8(result.bytes).expect("canonical JSON is UTF-8");
            println!(
                "{{\"canonical\":{},\"sha256\":\"{}\"}}",
                serde_json::to_string(&canonical).unwrap(),
                result.sha256
            );
        }
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}
