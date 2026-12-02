use std::{env, path::PathBuf};

use rust_async_backpressure_analyzer::analyze_path;

fn main() {
    let mut args = env::args().skip(1);
    let mut max_files = 1000usize;
    let mut root = None::<PathBuf>;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--max-files" => {
                let Some(value) = args.next() else {
                    eprintln!("--max-files requires a positive integer");
                    std::process::exit(2);
                };
                max_files = match value.parse::<usize>() {
                    Ok(limit) if limit > 0 => limit,
                    _ => {
                        eprintln!("--max-files requires a positive integer");
                        std::process::exit(2);
                    }
                };
            }
            "--help" | "-h" => {
                println!("Usage: rust-async-backpressure-analyzer [--max-files N] <path>\nScans Rust source and emits JSON findings with evidence and unsupported-pattern diagnostics.");
                return;
            }
            _ if arg.starts_with('-') => {
                eprintln!("unknown option: {arg}");
                std::process::exit(2);
            }
            _ if root.is_some() => {
                eprintln!("only one source path may be provided");
                std::process::exit(2);
            }
            _ => root = Some(arg.into()),
        }
    }

    let root = root.unwrap_or_else(|| ".".into());
    let report = analyze_path(&root, max_files);
    println!("{}", serde_json::to_string_pretty(&report).unwrap());
}
