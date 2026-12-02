use btree_page_inspector::{inspect, Limits};
use std::{env, fs, process::ExitCode};

fn main() -> ExitCode {
    let mut limits = Limits::default();
    let mut path = None;
    let mut args = env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--max-bytes" => match args.next().and_then(|s| s.parse().ok()) {
                Some(v) => limits.max_bytes = v,
                None => {
                    eprintln!("--max-bytes requires an integer");
                    return ExitCode::from(2);
                }
            },
            "--max-pages" => match args.next().and_then(|s| s.parse().ok()) {
                Some(v) => limits.max_pages = v,
                None => {
                    eprintln!("--max-pages requires an integer");
                    return ExitCode::from(2);
                }
            },
            "--help" | "-h" => {
                println!("Usage: btree-page-inspector [--max-bytes N] [--max-pages N] <fixture>");
                return ExitCode::SUCCESS;
            }
            _ if path.is_none() => path = Some(arg),
            _ => {
                eprintln!("unexpected argument: {arg}");
                return ExitCode::from(2);
            }
        }
    }
    let Some(path) = path else {
        eprintln!("Usage: btree-page-inspector [--max-bytes N] [--max-pages N] <fixture>");
        return ExitCode::from(2);
    };
    match fs::read(path)
        .map_err(|e| e.to_string())
        .and_then(|bytes| inspect(&bytes, limits))
    {
        Ok(report) => {
            let failed = !report.diagnostics.is_empty();
            println!(
                "{}",
                serde_json::to_string_pretty(&report).expect("serialize report")
            );
            if failed {
                ExitCode::FAILURE
            } else {
                ExitCode::SUCCESS
            }
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
