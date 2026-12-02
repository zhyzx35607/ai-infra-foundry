use rust_async_cancellation_auditor::{analyze_path, Limits};
use std::{env, path::PathBuf, process};
fn main() {
    let mut args = env::args().skip(1);
    let mut path = None;
    let mut limits = Limits::default();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--max-files" => {
                limits.max_files = args
                    .next()
                    .and_then(|x| x.parse().ok())
                    .unwrap_or_else(|| usage())
            }
            "--max-nodes" => {
                limits.max_nodes = args
                    .next()
                    .and_then(|x| x.parse().ok())
                    .unwrap_or_else(|| usage())
            }
            "-h" | "--help" => {
                println!(
                    "Usage: rust-async-cancellation-auditor [--max-files N] [--max-nodes N] PATH"
                );
                return;
            }
            _ if a.starts_with('-') => usage(),
            _ => {
                if path.replace(PathBuf::from(a)).is_some() {
                    usage()
                }
            }
        }
    }
    let Some(path) = path else { usage() };
    match analyze_path(&path, limits).and_then(|r| {
        serde_json::to_string_pretty(&r)
            .map_err(|e| rust_async_cancellation_auditor::Error::Io(e.to_string()))
    }) {
        Ok(s) => println!("{s}"),
        Err(e) => {
            eprintln!("error: {e}");
            process::exit(2)
        }
    }
}
fn usage() -> ! {
    eprintln!("Usage: rust-async-cancellation-auditor [--max-files N] [--max-nodes N] PATH");
    process::exit(2)
}
